# Maintaining the Computation Graph

This guide is for engineers who change the Computation Graph implementation in
`drasi-lib` and the contracts it shares with plugins and with **the Host**: the
Host SDK code (`drasi-host-sdk`) in the host program, which loads plugin
libraries and drives them through proxies in the graph. A lowercase "host" is
the host program itself, the application that embeds DrasiLib (see the
[glossary](../../docs/glossary.md#plugin-kind-role-component-and-publisher)).
It explains how the runtime is organized, which owner is responsible for each
piece of state and work, and how to make and validate a change without
breaking those ownership rules. It describes this repository (drasi-core) and
its integration in Drasi Server (the drasi-server repository, "the Server").
**Core** in this guide means the `drasi-core` crate: the query evaluator, its
indexes and the query adapter. The guide is a development description, not a
claim that every deployment or plugin is release-qualified.

**The Computation Graph is the only runtime in `drasi-lib`.** Each `DrasiLib`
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

Two meanings of "graph" matter here. The **Computation Graph** is the runtime
topology of components and connections. The **data graph** is the nodes and
relationships that Cypher and GQL queries match. Changing runtime wiring does not
require changing graph matching.

Read the first five sections in order: they cover the code layout, ownership,
the shared data boundary, one change followed end to end and the data
contracts. Each later section is a reference for one subsystem: descriptions,
lifecycle, reaction failures, query execution and bootstrap, reads, stateful
processing outside a query, recovery, cleanup, graph definitions and
configuration changes, plugin hosting, observability and diagnosis.
[Reference: types, states and limits](#reference-types-states-and-limits)
collects the exact names, state machines and limits.
[Making and validating a change](#making-and-validating-a-change)
explains how to check a design against the formal models and how to test and
measure a change, and an appendix maps the Component Graph design onto this
one.

The repository-local references describe the
[graph definition format](../../docs/reference/graph-definition.md),
[configuration changes](../../docs/reference/managed-configuration.md#change-records-and-comparison),
and [capabilities and compatibility](../../docs/reference/capabilities.md).
The [definition corpus](../../components/host-sdk/tests/definition_corpus/documents/README.md)
states the round-trip, comparison and refusal checks.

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
20. [Appendix: map from the Component Graph design](#appendix-map-from-the-component-graph-design)

Code links point into this checkout. Named symbols identify entry points without
relying on line numbers, which move with edits.

## How the code is organized

The Computation Graph spans several crates: the runtime in `drasi-lib`, the
shared contracts, the query engine, the plugin SDK and ABI, the Host SDK and
the plugins. The first table says what each crate owns and how they may
depend on each other; the second maps `drasi-lib`'s modules.

### Crates

| Crate | Path | Responsibility |
|---|---|---|
| `drasi-lib` | [`lib/`](../README.md) | `DrasiLib`, the graph runtime, graph definitions, query authoring, built-in application components, managed configuration and observability |
| `drasi-contracts` | [`components/contracts/`](../../components/contracts/src/lib.rs) | Contracts shared by the runtime, the Host and plugins: envelopes, codecs, ports, component descriptions, delivery failures, lifecycle errors, the pause gate, owned-worker helpers and telemetry definitions. It owns no graph, storage or transaction. |
| `drasi-core-types` | [`core-types/`](../../core-types/src/lib.rs) | Shared values: `ComponentId`, `ComponentName`, `StreamId`, element models and `DataValue` |
| `drasi-core` | [`core/`](../../core/src/lib.rs) | The query evaluator, indexes and the [query adapter](../../core/src/graph/query_adapter.rs): `QueryInputBatch` and the `QueryEvaluator` methods the query plugin calls inside the Host's processing transaction, plus `QueryExecution`, which binds an evaluator to an `IndexBundle` for DrasiLib's test-only query model |
| `drasi-query-ast`, `drasi-query-cypher`, `drasi-query-gql`, `drasi-functions-cypher`, `drasi-functions-gql` | [`query-ast/`](../../query-ast/src/lib.rs), [`query-cypher/`](../../query-cypher/src/lib.rs), [`query-gql/`](../../query-gql/src/lib.rs), [`functions-cypher/`](../../functions-cypher/src/lib.rs), [`functions-gql/`](../../functions-gql/src/lib.rs) | The query AST, the Cypher and GQL parsers and their function libraries |
| `drasi-middleware` | [`middleware/`](../../middleware/src/lib.rs) | The source-change middleware stages (`map`, `jq`, `relabel`, `decoder`, `parseJson`, `promote`, `unwind`), each behind a Cargo feature; the query plugin registers them |
| `drasi-query-common` | [`components/query-common/`](../../components/query-common/src/lib.rs) | Query definitions, configuration and execution settings. The query plugin takes input preparation, result projection, input scopes and the reset-owner check from it, and the Host's processing reset takes `QueryResetMarker`. Its output and state types (`QueryOutputState`, `QueryResults`) and recovery helpers back DrasiLib's test-only query model |
| `drasi-continuous-model-query` | [`components/continuous-models/query/`](../../components/continuous-models/query/src/lib.rs) | The query plugin: the Continuous Query kind `drasi.continuous-model/query` and the query factory `QueryConfig` queries use |
| `drasi-plugin-abi` | [`components/plugin-abi/`](../../components/plugin-abi/src/lib.rs) | The C ABI of plugin libraries: versions, tables and extension symbols |
| `drasi-plugin-sdk` | [`components/plugin-sdk/`](../../components/plugin-sdk/README.md) | The traits plugin authors implement, the stateful continuous model runtime the query plugin and other stateful models run on, the export machinery and the conformance kits |
| `drasi-host-sdk` | [`components/host-sdk/`](../../components/host-sdk/README.md) | Loading plugin libraries, the proxies that drive them, Host services and managed recipes |
| Plugins | [`components/{sources,bootstrap-providers,continuous-models,reactions}/`](../../components/PLUGINS.md) | Sources, bootstrap providers, continuous models and reactions, one plugin crate each; the multi-role mock plugin is in `components/mock/` |
| Resource plugins | [`components/{state-stores,secret_stores,identity-providers}/`](../../components/PLUGINS.md) | State stores (linked statically only), secret stores and identity providers: provider factories (`PluginDefinition::with_providers`), not graph components |
| `drasi-test-components` | [`components/testing/`](../../components/testing/src/lib.rs) | Deterministic test components for sources, bootstrap providers, continuous models and reactions: real plugins loaded through the Host SDK, in no production registry |
| `shared-tests` | [`shared-tests/`](../../shared-tests/src/lib.rs) | Evaluator use cases (`use_cases`) that each state store's tests run against its own indexes (`QueryTestConfig`) |
| `drasi-instance-host` | [`components/instance-host/`](../../components/instance-host/README.md) | Running a `DrasiLib` instance in a separate process, including the child instances of isolation groups |
| `drasi-bridge` | [`components/bridge/`](../../components/bridge/README.md) | DrasiLib's built-in inter-instance bridge: the `drasi.source/bridge` and `drasi.reaction/bridge` kinds, built on the plugin SDK and registered statically (`drasi_bridge::built_in()`). Internal infrastructure, not a plugin: the plugin standards do not govern it ([design](../../components/bridge/DESIGN.md)) |
| `drasi-http-delivery-receiver` | [`components/http-delivery-receiver/`](../../components/http-delivery-receiver/README.md) | The reference receiver of the HTTP delivery reaction's confirmation protocol (`HttpDeliveryEndpoint`). Not a plugin: it owns a `DeliveryRunner`, so it depends on `drasi-lib` |
| `drasi-config-store-redb` | [`components/config_stores/redb/`](../../components/config_stores/redb/src/lib.rs) | The persistent configuration store; the in-memory store is part of `drasi-lib` |

Dependencies point one way. A plugin library, as
`make check-plugin-dependencies` builds it (each plugin alone, with its
`dynamic-plugin` exports), depends on the plugin SDK, which carries the
contracts and shared values, and on shared `*-common` libraries, never on
`drasi-lib`, `drasi-core` or the query parsers; only the query plugin also uses
the query engine. No plugin declares `drasi-lib` or `drasi-host-sdk` in any
dependency section, dev and optional dependencies included
([`ci/check_plugin_dependencies.py`](../../ci/check_plugin_dependencies.py)):
a plugin test that needs a DrasiLib graph goes in the Host SDK's suites, as
the arithmetic model's
[recovery test](../../components/host-sdk/tests/arithmetic_recovery.rs) does.
The Host SDK, the instance host, the redb configuration store and
`drasi-http-delivery-receiver`, none of them plugins, depend on `drasi-lib`.
`drasi-lib` never depends on a plugin or on the Host SDK at run time: its own
integration tests load the query plugin through the Host SDK as path-only
dev-dependencies, and tests that need other crates built on `drasi-lib` live
in [`lib-integration-tests`](../../lib-integration-tests).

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
| [`component.rs`](../src/graph/component.rs), [`contract.rs`](../src/graph/component/contract.rs), [`hooks.rs`](../src/graph/component/hooks.rs), [`lifecycle.rs`](../src/graph/component/lifecycle.rs) | The component traits (`Component` and the role traits `Source`, `ContinuousModel`, `Reaction`, `Service` and `BootstrapProvider`), lifecycle hook contexts and the observed state model |
| [`graph/query/`](../src/graph/query.rs) | `QueryConfig` authoring around the selected query factory: declarations ([`configuration.rs`](../src/graph/query/configuration.rs)), the authoring and construction contract ([`construction.rs`](../src/graph/query/construction.rs)), assembly ([`pipeline.rs`](../src/graph/query/pipeline.rs)), bootstrap state, scheduled work and the read API. Its test-only `fixture` module is the evaluator DrasiLib's own unit tests use. |
| [`bootstrap.rs`](../src/graph/bootstrap.rs) and its [`ports.rs`](../src/graph/bootstrap/ports.rs), [`provider.rs`](../src/graph/bootstrap/provider.rs), [`component.rs`](../src/graph/bootstrap/component.rs), [`relay.rs`](../src/graph/bootstrap/relay.rs), [`snapshot_server.rs`](../src/graph/bootstrap/snapshot_server.rs), [`serve.rs`](../src/graph/bootstrap/serve.rs), [`output.rs`](../src/graph/bootstrap/output.rs) and [`composite.rs`](../src/graph/bootstrap/composite.rs) | Bootstrap ports, sessions and bootstrap providers: the pipe-backed provider, the provider component, the relay, the snapshot server, how sessions are served and composites |
| [`output.rs`](../src/graph/output.rs) | Output bindings, the output catalogue that reads any output, and state transfer |
| [`control.rs`](../src/graph/control.rs) | The bounded control plane for peer notifications |
| [`bounded.rs`](../src/graph/pipe/bounded.rs), [`broadcast.rs`](../src/graph/pipe/broadcast.rs), [`ranked.rs`](../src/graph/pipe/ranked.rs), [`retained.rs`](../src/graph/pipe/retained.rs), [`qos.rs`](../src/graph/pipe/qos.rs), [`shared_storage.rs`](../src/graph/pipe/shared_storage.rs), [`feedback.rs`](../src/graph/pipe/feedback.rs) | Connections between components, their retention, and the accounting of the feedback drain |
| [`incarnations.rs`](../src/graph/incarnations.rs) | The incarnation the graph assigns to each output numbering |
| [`producer_progress.rs`](../src/graph/recovery/producer_progress.rs), [`source_progress.rs`](../src/graph/recovery/source_progress.rs), [`delivery.rs`](../src/graph/delivery.rs) | Progress owners, their progress readers (`SourceProgressReader`) and completion ledgers |
| [`middleware.rs`](../src/graph/continuous_models/middleware.rs), [`transaction.rs`](../src/graph/continuous_models/transaction.rs), [`time_merge.rs`](../src/graph/continuous_models/time_merge.rs) | The built-in continuous models: stateful processing outside queries |
| [`inspection.rs`](../src/graph/inspection.rs), [`entities.rs`](../src/graph/inspection/entities.rs), [`inventory.rs`](../src/graph/inspection/inventory.rs) | `GraphInspector`, publication history, `TopologySource` and the inventory's entities and links |
| [`component_graph/`](../src/component_graph.rs) | `ComponentGraphView` (`DrasiLib::component_graph`): a read-only inspection view of this instance's graph that holds only weak references, with event history and status waits. Despite the name it is not the retired Component Graph runtime |
| [`component_events.rs`](../src/component_events.rs) | Component status and the lifecycle events that report its changes |
| [`application/`](../src/application.rs) | The built-in application source, reaction and bootstrap provider |
| [`config.rs`](../src/config.rs), [`state_stores.rs`](../src/state_stores.rs) | Instance and query configuration (`DrasiLibConfig`, `QueryConfig`, `QueryInputConfig`) and configuration snapshots; the state stores a query selects (`StateStoreRef`) |
| [`channels.rs`](../src/channels.rs), [`queries.rs`](../src/queries.rs), [`query_results.rs`](../src/query_results.rs) | The public integration types: source-event and query-result exchange types, the query APIs and the results application reactions decode |
| [`observability/`](../src/observability.rs), [`metrics/`](../src/metrics.rs) | Logs, traces, metrics and lifecycle-event history; query output and progress metric snapshots |
| [`test_support/`](../src/test_support.rs) | The `test-support` feature: query test clocks, hook contexts for tests, a results view and the reconciliation recording |
| [`workers.rs`](../src/workers.rs) | `drasi_lib::workers`, the re-export of the cancellation-safe worker ownership helpers in `drasi_contracts::runtime::workers` |
| [`error.rs`](../src/error.rs) | Public errors that keep their typed causes |

Shared types live in `drasi-contracts` or `drasi-core-types` and are
re-exported from `drasi_lib::graph`, so there is one type identity. Do
not copy an encoding, hash or contract back into `drasi-lib`, and do not move a
graph, storage or transaction owner into the contracts crate. The graph
definition document types (`drasi_contracts::definition`) and the
configuration change (`drasi_contracts::configuration_change`) are contracts
too; `drasi-lib` compiles and applies them.

## Ownership and the two assembly paths

Every component, a query included, belongs to its instance's one graph. A
query reaches that graph by one of two assembly paths: a graph definition
entry of kind `drasi.continuous-model/query`, built by that kind's factory, or
a `QueryConfig` (the `Query` builder or `add_continuous_model`), assembled
around the registered query factory. Both give the same query component. This
section covers the graph's ownership model and vocabulary, component
identity, what the DrasiLib APIs do, and how factories build components.

### One instance owner, directly hosted queries

Each `DrasiLib` instance has one root graph. Single additions,
definition entries and component batches share that instance's namespace. Adding a batch
adds members to the same root; it does not create a competing runtime. Cloning
a `DrasiLib` value or a control handle does not create another graph.

One topology merge (`merge` and `check_merge` in
[`runtime/managed.rs`](../src/graph/runtime/managed.rs)) joins every batch to
the root, whether it is accepted at build (`DrasiLibBuilder::with_components`,
`with_component_batch_factory`) or later as a process-local batch
(`DrasiLib::add_components`, `create_components`). It refuses a component
whose ID or name the graph already has (`GraphError::DuplicateComponentId`,
`DuplicateComponentName`). A resource that two batches declare must match in
its declaration, configuration, dependencies and, when either batch supplies
one, its handle ("resource … already exists with a different declaration or
binding").

The graph's vocabulary:

| Term | Meaning |
|---|---|
| Component | A lifecycle-owned unit with one role (`ComponentRole`): `Source`, `ContinuousModel`, `Reaction`, `Service` or `BootstrapProvider`, and an optional implementation kind (`<publisher>.<role>/<name>`). A Continuous Query is a continuous model with its descriptor's `continuous_query` flag set (`with_continuous_query`, `is_continuous_query()`). |
| Port | A named input or output with a declared schema. Data ports carry the live change stream; bootstrap ports carry addressed bootstrap sessions (`PortKind`). |
| Edge | A declared connection from an output port to an input port |
| Pipe | The object that carries envelopes along an edge, with its own capacity and delivery policy: one of the `DesiredPipe` kinds (bounded, byte-bounded, broadcast, retained, QoS, ranked, external); see [Connections and delivery](#connections-and-delivery) |
| Resource | A storage, bootstrap, identity or other service that a component needs. `ResourceSpecification` declares it; `ResourceHandle` supplies the typed service and the claims it provides (`ResourceHandle::with_claims`). |
| Recipe | The stored, reconstructible description of a component or resource (implementation identity, configuration version and configuration) from which the graph can build it again |
| Factory | Code that constructs a component from a declared specification and its resolved resources (`ComponentFactory`) |
| Controller | The graph's lifecycle coordinator ([`engine/controller.rs`](../src/graph/engine/controller.rs)) |
| Node task | The graph-owned task that runs one component's processing |
| Revision, generation, epoch | The version of the declared topology; one constructed instance of a component; one lifecycle operation on that instance |

Three vocabularies describe resources. A **role** says what an
implementation is: `Role` has all eight, and `ResourceRole` the three resource
roles (`StateStore`, `SecretStore`, `IdentityProvider`). A **purpose**
(`ResourcePurpose`, thirteen values) says what a bound resource is to its
user: `StateStore` is a store, `State` is state kept in one. A **dependency
slot** says where a component binds it: a factory names its slots in
`FactoryDescriptor::dependencies`, each with a purpose. Definitions declare
`stateStores` and select one with `stateStore` on components, admission, pipes
and defaults; the definition compiler then binds each slot a factory declares
([`compile/slots.rs`](../src/definition/compile/slots.rs)). The common slots:

| Slot | Bound to | Declared by |
|---|---|---|
| `processing` | A `processing` entry on the component's state store, with its publication | Plugin continuous models that use the Host's indexed processing, such as the query plugin |
| `indexes` | The component's state store | DrasiLib's middleware and transaction models, and a `QueryConfig` query |
| `storage` | A `sourceTimeMergeStorage` entry on the store | The source time merge model |
| `state` | The component's state store, for key-value component state | Plugin sources and reactions that declare `component_state` |
| `source_progress` | For a plugin source, the state store that keeps its port view. For a `QueryConfig` query and DrasiLib's own continuous models, a `sourceProgress` entry: the saved input positions | Plugin sources that declare `source_progress`; those models |
| `input_progress` | A `sourceProgress` entry for graph-owned handled-input progress | Plugin continuous models without committed input progress, and Handled reactions that are not delivery reactions |
| `admission` | The source's admission journal | Sources that declare `source_admission` |
| `identity` | An identity provider | Components that take activation or on-demand credentials |
| `delivery` | A `deliveryReaction` entry on the store | Delivery reactions |
| `output_snapshots` | An `outputSnapshots` entry | Components that read other outputs' current state |

Some built-in components also bind graph-wide entries (`middleware`,
`continuous_models`, `scheduling`, `inspection`, `journal`), and a
`QueryConfig` query binds its `declaration`, `backend` and `bootstrap` too. The
`Provider*` API names (`ProviderFactory`, `ProviderHandle`, `ProviderEntry`)
cover every resource role, and query-engine names such as `IndexBundle` name
real indexes; in prose, name the specific resource role.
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
factory is selected explicitly, with `with_query_factory`, `with_plugins`
(which takes it from the host's plugins together with their component
factories), `register_query_factory` or the `query_factory` of the pipeline
builder `DrasiLib::pipeline` returns. A missing factory
is an error, not a reason to fall back to another implementation. The plugin
owns its evaluator, while graph resources own transactions and cleanup.
Queries have no separate execution host, private query graph or Host
evaluator call.

```mermaid
flowchart TB
    D[DrasiLib] -->|owns| R[Root graph]
    R -->|owns| S[Source components]
    R -->|owns| Q[Selected query plugin component]
    R -->|owns| A[Reaction components]
    R -->|owns| N[Continuous models and services]
    Q -->|uses| EV[Shared drasi-core query evaluator]
    R -->|owns| TM[Scheduled-work source of a QueryConfig query]
    S -.->|graph changes| Q
    Q -.->|graph changes| A
```

The solid `owns` and `uses` arrows show ownership; the dotted `graph changes`
arrows show where data flows. The scheduled-work source is the helper of a
`QueryConfig` query; a definition's query receives its due work through its
wakeup source. A source can serve several
query inputs without any query owning the source's lifecycle.
Query-local subscriptions and storage still have their own cleanup obligations.

Read [`instance.rs`](../src/graph/instance.rs) for the root driver and
its graph lease (`GraphLease`, the driver's exclusive hold on the root graph),
[`runtime/configuration.rs`](../src/graph/runtime/configuration.rs)
for configuration-owner operations and
[`runtime/query_assembly.rs`](../src/graph/runtime/query_assembly.rs) for
query declarations. Generation-fenced lifecycle groups start and stop a
query together with its exclusive helpers, and the root task registry keeps all
processing and cleanup when a caller stops waiting. Stop decisions must inspect
every member of the group: a stopped evaluator can still have an active
helper. DrasiLib's stop operations (`stop_continuous_model_by_id` and the
others) finish those helpers before reporting completion, without stopping a
shared source.

A `QueryConfig` query that cannot be prepared stays inspectable: assembly binds
a declaration resource (`QueryDeclaration`) that records its typed
preparation error or the dependencies it waits for, and does not run the
query. Missing dependencies are waits, while invalid
configurations are failures that need correction. The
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
| A new component without an authored `id` gets a random UUID, or, with `with_predictable_component_ids(true)`, a predictable one: a domain-separated SHA-256 over the instance ID, its name, its kind, its configuration's state fingerprint and fingerprint version, its producers' IDs and its bound stores' names and kinds. The compile derives them in passes in dependency order, so the state fingerprint is the one the component has with its producers' own IDs, whether they joined in the same change or before it. Existing components keep their stored IDs. Predictable IDs, like a persistent configuration store, provide `stableComponentIds`, and a component with an authored `id` has it too. A component that provides `persistence` requires it, because its persistent state is keyed by its ID. | [`builder.rs`](../src/builder.rs), [`compatibility/host.rs`](../src/definition/compatibility/host.rs) (`HostFacts`), [`compile/predictable.rs`](../src/definition/compile/predictable.rs) |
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

### DrasiLib APIs assemble graph components

The DrasiLib APIs offer a query configuration interface over graph components.
The Computation Graph is the only runtime; no feature selects another.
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
Declared queries (a definition entry or a `QueryConfig`) and explicitly
assembled queries use the same query component. Explicit assembly can omit the
declaration metadata and API adapters; neither path creates a private query
graph or another execution host. A query reads only graph inputs: an input that
names a declared component without a graph output port fails the query's
declaration ("query input '…' has no graph output port"), and one that names a
component not yet declared waits for it.

Factories construct reconstructible components from declared specifications;
supplied objects are already constructed. Both enter the same ownership model.
An opaque supplied object does not become reconstructible because inspection can
display it.

A `ComponentFactory`
([`engine/specification.rs`](../src/graph/engine/specification.rs)) has four
required methods; everything else has a default:

| Method | Required | What it does |
|---|---|---|
| `descriptor()` | Yes | The `FactoryDescriptor`: implementation identity, role, configuration version and schema, and resource dependencies |
| `declare(&DeclareContext)` | Yes | The pure instance declaration ([Where declarations come from](#where-declarations-come-from)) |
| `validate(&ComponentSpecification)` | Yes | Pure validation after the generic schema and dependency checks; `validate_resources` and `validate_scope` call it by default |
| `create(ConstructionContext)` | Yes | Builds the component; it must be cancellation-safe and must not start processing |
| `kind_capabilities()` | No | The kind's four lists; the default claims nothing |
| `specification_from_config(id, configuration)` | No | Describes a stored configuration without building anything; the default refuses ("does not support configuration-only descriptions") |
| `supports_state_reconstruction()`, `live_update_modes(..)`, `validate_update_plan(..)` | No | Update planning ([Live updates](#live-updates-assess-then-apply-at-a-boundary)); by default the factory does not rebuild state and declares no live boundary |
| `binds_inputs()` | No | Whether construction waits for, and reads, the resolved input bindings; the default is no |
| `port_formats()`, `primary_ports()`, `record_namespace(..)`, `query_read_ports(..)`, `record_schemas()` | No | Port formats, the primary ports a shorthand resolves to, the namespace an output's records carry, query-readable ports and the schemas of persisted records |
| `owned_state()`, `transactional_step()`, `pairs_with_source()`, `query_authoring()`, `dependency_slots()`, `configuration_json_schema()` | No | Orphan-pruning inventory, transaction-step and paired-provider markers, `QueryConfig` authoring, the slots a definition binds and the published JSON Schema |

**Where factories are registered.** The graph looks a factory up by its kind and
version (`ImplementationIdentity`) in a `FactoryRegistry`
([`engine/topology.rs`](../src/graph/engine/topology.rs)). `register` refuses a
kind that is not `<publisher>.<role>/<name>` for the factory's own role, and a
duplicate identity; `get_by_name` resolves a kind written without a version only
when exactly one version is registered. `FactoryRegistry::standard()`
([`component/factories.rs`](../src/graph/component/factories.rs)) registers
DrasiLib's built-in kinds: the middleware model, the transaction model, the
source time merge model, the topology source, the configuration-changes source
and the query scheduled-work source. `DrasiLibBuilder::with_plugins` fills the
registry from a host's `PluginSet` (`PluginSet::component_factories`: the Host
SDK's `PluginRegistry` gives the standard factories plus every registered
plugin's), and `with_component_factories` sets it explicitly, which wins over
the plugins'. Without either, an instance has the standard registry. A new
built-in kind is a factory registered in `FactoryRegistry::standard()`.

**What `create` receives and returns.** `ConstructionContext` holds everything
one build may use:

- the component's identity: `instance_id`, `graph_id`, `component_id`,
  `generation`, `component_name()` and the stored `specification`;
- `configuration()`: its settings, with references resolved through the bound
  resources;
- `resources::<T>(slot)`: the typed resources bound to a slot, and
  `bound_claims()`, what they provide;
- `input_bindings()` (only for a factory whose `binds_inputs()` is true),
  `bootstrap_producers()` and `has_data_inputs()`;
- `is_replacement()` and `update_directive()`: whether this build replaces a
  generation, and the accepted update it must carry or refuse;
- `output_catalogue()`, read-only access to other components' outputs, and the
  telemetry and log bindings (`telemetry()`, `plugin_metrics(..)`,
  `component_log_binding()`).

`create` returns a `ConstructedComponent` of the factory's role
(`ConstructedComponent::source(..)`, `continuous_model(..)`, `reaction(..)`,
`service(..)` or `bootstrap_provider(..)`), or a `ComponentCreationError` with
its disposition. It builds the object and takes its resources, but starts no
work: processing begins with `start`
([Six lifecycle hooks with typed contexts](#six-lifecycle-hooks-with-typed-contexts)).
The graph then compares the instance's description with the factory's
declaration ([Where declarations come from](#where-declarations-come-from)). The
developer guide teaches the author's side in
[Implement a component factory](developer-guide/README.md#implement-a-component-factory).

Start with [`component.rs`](../src/graph/component.rs) for execution
boundaries,
[`engine/specification.rs`](../src/graph/engine/specification.rs) for
construction and resource contracts and
[`component/factories.rs`](../src/graph/component/factories.rs) for the
built-in kinds. The
[pipeline assembly tests](../tests/queries/pipeline_assembly.rs)
protect the shared behavior.

## Inputs, result nodes and query chains

A query reads producer outputs and publishes result rows that other components
can read in turn. This section covers the data both sides exchange, how a
query names its inputs, and what a chain of queries needs beyond a live edge: a
starting view, and replay after a restart.

### Learn the shared data boundary first

A query takes source changes on one side and publishes result-row differences
on the other. Inside the graph, standard sources and continuous models, queries
included, exchange the same **`drasi.graph-change` data** (schema
version 2). A query result is a graph node like any other, so another query can
subscribe to it without a query-to-source adapter.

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
`component` (a string selects a name, `{id: <uuid>}` selects an ID), an
optional output `port`, a middleware `pipeline` and an optional per-input
`enableBootstrap`. Its `nodes` and `relations` fields are refused when the
query is assembled ("query input label selection belongs in the graph, not in
query inputs"). A graph definition writes a query's inputs as producer names,
`name.port`, or maps with `from`, `port`, `toPort`, `as`, `initialState`,
`pipe`, `config` and `policy`. An input can be the output of any source or
continuous model, a query included.

This builder creates a second query over an existing query's rows:

```rust
let count = drasi_lib::Query::cypher(drasi_lib::ComponentName::try_new("low-stock-count")?)
    .query("MATCH (r:Result) RETURN count(r) AS Items")
    .with_input_by_name(drasi_lib::ComponentName::try_new("low-stock")?)
    .with_result_label("LowStockCount")
    .build();
```

The corresponding configuration fields are:

```yaml
inputs: [low-stock]
result:
  label: LowStockCount
```

`with_input_port_by_name(component, port)` (or `with_input_port_by_id`), or
`inputs: [{component: low-stock, port: out}]`, selects a particular port; a
definition writes `low-stock.out` or `{from: low-stock, port: out}`.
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
| Add the downstream after the upstream has state | Bind live input first, capture a snapshot and its cursor (an `OutputCursor`: the producer's epoch and a committed logical sequence), then suppress buffered changes covered by that cut |
| Restart a volatile downstream query | Rebuild its input view, including deletions that happened while it was stopped |
| Restart a persistent downstream query | Validate the saved producer epoch and replay after its committed input cursor; see [chained persistent queries](#chained-persistent-queries) |
| Intentionally read future changes only | Disable bootstrap explicitly; do not turn unavailable snapshot support into an empty snapshot |

Each data edge carries a **state lane**, a 64-envelope session pipe on which
the producer's current state arrives before its live changes, unless the edge
asks for no initial state or the query has a seed of its own;
[Bootstrap travels over bootstrap ports](#bootstrap-travels-over-bootstrap-ports)
explains how the graph serves it and which edges get none.

The same evaluator processes the snapshot, the replay and later live changes.
Query readiness means initialization completed, not that every queued replay
item or output handoff has finished.

<a id="chained-persistent-queries"></a>

### Chained persistent queries resume through their data connection

A persistent downstream query that reads a persistent upstream query through
its input's state lane, the default for configured query-to-query chains, commits
the upstream's output identity with its snapshot watermark and completion
marker. On restart its data connection asks the upstream to replay after that
identity and its last committed logical input sequence (`replay_after`), not
after the snapshot cut or the last enqueued item. The retained envelopes go
through normal processing before buffered live input, and receiving the
replay head does not advance the checkpoint.

A retention gap or a different producer epoch reaches startup as a
typed `Gap` or `EpochChanged`. The receiving query's **recovery policy**
decides what happens next: `QueryRecoveryPolicy`, set as `recovery: strict` or
`recovery: autoReset` in a stateful continuous model's `config`, and as
`recoveryPolicy` in a `QueryConfig`. It is not the component's `recovery`
entry, whose guarantees (`acceptance`, `replay`, `committedProcessing`,
`publication`, `externalEffects`) decide what the component requires of its
inputs and resources. With
`strict`, the default, the query reports the gap or changed epoch and fails
without rescanning. With `autoReset` it resets the **receiving query** and
bootstraps it again for supported reset conditions. That requires a configured
bootstrap to rebuild from ("recovery: autoReset requires a configured
bootstrap to rebuild state from") and is refused for a persistent reset while
durable output destinations are bound; it neither resets the upstream nor
treats every error as permission to start empty. The policy is applied by the
plugin SDK's stateful continuous model runtime, which the query plugin runs on
([`continuous_model/recovery.rs`](../../components/plugin-sdk/src/continuous_model/recovery.rs)). The `indexed_edge_restart_*` cases in the
[loaded query-chain tests](../../components/host-sdk/tests/query_plugin/durable/bootstrap/coordinated/chain.rs)
cover a restart over the plain data connection, including an update and a
delete missed while the downstream was stopped. A process-kill test of a
durable chain is still
[open work](computation-graph-remaining-work.md#cw-109).

## Following one change through the runtime

One path carries a change from a source to its subscribers:

```text
source output -> continuous model or query input -> reaction or another continuous model
```

Consider a source update that makes a product enter the low-stock result:

1. The source component writes a graph-change envelope to its output port,
   stamped with its stream, its sequence and any resumable source position
   (opaque bytes, `SystemMetadata::with_source_position`).
2. The query's input connection carries it. For a `QueryConfig` query, assembly
   connects each input through a ranked pipe into the query's shared bounded
   inbox (`RankedInputQueue`), which applies backpressure; a definition's input
   uses the pipe its entry names, a bounded queue by default. An input from a
   source that admits durably (`admission`) uses its QoS connection instead. A
   source change and an upstream continuous model's output take the same path.
3. The graph selects an available input and calls the query's `transform`. The
   query reads the input's source and progress metadata, runs the input's own
   middleware, if any
   ([Input-local middleware](#input-local-middleware-trusts-bindings-not-event-claims)),
   and evaluates the change inside the Host's processing transaction
   ([The runtime wraps the evaluator](#the-runtime-wraps-the-evaluator-it-does-not-replace-it)).
4. With atomic publication, index mutations, input progress, the canonical
   result nodes and output history commit together. The query then publishes
   its in-memory result view, confirms `QuerySourceProgress` (the query's
   committed input) and returns output to the graph. This progress publication
   can happen before outgoing delivery. Sends to downstream connections are not
   part of the transaction, except journal appends that share the query's
   storage group
   ([Shared storage](#shared-storage-removes-one-commit-gap-not-every-gap)).
5. The graph forwards the emitted envelopes through the selected output pipes.
   When every required branch has accepted a batch, it calls the continuous model's
   `delivery_completed` hook and drains bounded continuations, which are further
   emissions for the same input. Only after that work succeeds does it publish
   the optional graph-owned handled-input progress
   ([volatile handled-input progress](#the-graph-can-own-volatile-handled-input-progress))
   and acknowledge the input to the upstream pipe (`HandlingOutcome::Handled`;
   see [Queue acceptance, processing and effects are separate](#queue-acceptance-processing-and-effects-are-separate)).
6. Reactions connected to the query receive its committed results; a reaction
   with a snapshot input first receives the query's current contents. The
   reaction's node acknowledges each input at the boundary the reaction declares
   (`Reaction::completion`: `Accepted` or `Handled`). Acceptance into a
   reaction's own queue is not proof that an external effect completed.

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

Every component exchanges the same envelopes, and every downstream owner
decides from their metadata what it has already processed. This section
covers what an envelope carries, the one graph-change contract, the identities
and positions that order changes, incarnations, the default ordering policy and
explicit source-time merging.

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
  any other query-row format. Subscribers that materialize results keep
  aggregate groups in the same identity-keyed row collection as
  other results. A separate latest-aggregate slot leaves snapshot rows stale and
  loses independent groups and deletions.
- **Result updates are full replacements.** Added rows carry full nodes; updates
  use `Updated` with `Replace` semantics and a full after-image. Non-aggregate
  row updates also carry the full before-image; aggregation has one only when the
  evaluator supplied it. Removals use `Deleted` with the old full node. A `Noop`
  produces no operation. Aggregation and default flags are query-facing context,
  not commands to delete a row. These rules justify a simple keyed replacement
  view for query results, but not for arbitrary source patches.
- **Row identity is opaque and the dataset is scoped.** The identity comes from
  the evaluator signature, so equal values can be separate rows. The dataset
  namespace (`drasi_contracts::output::identity::dataset_namespace`) hashes the construction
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
  falling back to the supplied production time when it is absent. A
  `QueryResult`'s timestamp is production time, including for scheduled output.
  Envelope logical event and due times stay separate from transport counters and
  local wait clocks. Result metadata is projected when a subscriber decodes a
  `QueryResult` (`QueryChangeCodec::to_query_result`), not duplicated
  throughout execution.
- **One format version each.** The binary envelope codec
  (`BinaryEnvelopeCodec::VERSION`) and the plugin ABI (`ABI_VERSION`,
  `WIRE_VERSION`; see [Plugin ABI versions](#plugin-abi-versions-and-load-time-checks))
  have no decoder or migration for earlier formats or for other query-row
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
| HTTP, gRPC and SSE notification reactions | Graph-change data from any source or continuous model, queries included; output identity comes from declared input bindings |
| Application reaction | Any producer output whose schema it names, handed to the program as `InputEnvelope`s through a channel or a callback; the program decodes a query's output with `QueryChangeCodec::to_query_result` |
| Query input | Graph changes plus its explicitly supported control, bootstrap and complete-transaction protocols |
| Snapshot-replacing reaction input | Its producers' starting state at each start, before any change: on a plugin input listed in `Capabilities::snapshot_inputs`, or on the bootstrap input of an application reaction built with `application::snapshot_input` ([a reaction's starting state](#input-bindings-and-component-owned-resources)) |

The network path does not require a query annotation. It also does not
treat scheduling controls or snapshot and progress recovery frames as change
notifications (`ChangeNotification`). Check
[`network-common/src/wire.rs`](../../components/network-common/src/wire.rs)
and [`graph_view.rs`](../../components/contracts/src/data/graph_view.rs)
separately from `QueryChangeCodec::to_query_result`, which decodes a query's
output into a `QueryResult` for programs and tests.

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

A query's recovery identity uses its graph and query IDs under the instance's
construction scope, however the query was assembled. A query never reads or
adopts storage written under another identity, and a mismatch is no licence to
delete it. Transport sequences are separate: the graph keeps each output
port's last sequence across a replacement, and a new object's outputs stay
above it (`StartContext::output_sequence_floors`).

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

Two rules decide which logical position an output carries:

- A **stateless relay** (a continuous model that keeps no state and passes
  envelopes through unchanged) keeps the original producer's logical
  position. `GraphProducerProgress::read_boundary` reads that position from the
  envelope's lineage, and `GraphInputProgress::with_subscriber_boundary`
  restores it for the subscriber's progress owner; matching a source name or
  copying an annotation is not proof.
- A continuous model that emits new envelopes gets positions of its own. It
  must not reuse its input's: one that expands one query result into two
  envelopes and labels both as the ancestor's same logical result makes the
  subscriber discard the second as a duplicate.

Both rules apply to normal and batched inputs, and the original and immediate
transport progress advance independently. Retained paths keep already queued
input through a supported replacement. The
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
`{component}/{port}/{incarnation}/{sequence}.{ordinal}`, or
`{component}/{port}/{incarnation}/{first-sequence}.{first-ordinal}-{last-sequence}.{last-ordinal}`
for a batch
([`network-common/src/config.rs`](../../components/network-common/src/config.rs)),
so a destination can deduplicate across producer restarts. A change without a
producer marker is an error ("carries no producer marker"), because every
graph output carries one.

Read [`incarnations.rs`](../src/graph/incarnations.rs),
[`producer_identity.rs`](../../components/contracts/src/graph/producer_identity.rs)
and `validate_recorded` in
[`producer_progress.rs`](../src/graph/recovery/producer_progress.rs).

### Default ordering preserves each producer's progress

The configured query inbox is a `RankedInputQueue` shared across the query's
inputs. It compares the earliest admitted sequence from each producer by source
time, configured input rank and sequence. It never moves a later sequence ahead
of an earlier outstanding event from the same producer, even if timestamps go
backwards; otherwise a simple high-water checkpoint could skip unprocessed
input.

Admission to this inbox blocks when it is full. On the output side each
subscriber's connection decides delivery: a bounded pipe backpressures the
query, and a broadcast pipe keeps bounded history under its lag policy without
backpressure. Changing the order of the input list changes the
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
`SourceTimeMergeDefinition::specification` supplies the recipe of the standard
`drasi.continuous-model/source-time-merge` kind, and its storage uses one pinned
`sourceTimeMergeStorage` resource recipe, which the Host and Drasi Server
share. A merger with a custom schema is constructed directly in Rust instead.
There is no explicit source-watermark protocol or retroactive query correction,
and a merger built from the recipe does not adopt state that a directly
constructed merger wrote under another construction scope.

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
[`description.rs`](../../components/contracts/src/component/description.rs).
`drasi_lib::graph` re-exports the types and checks a graph uses
(`Capability`, `Claim`, `InstanceClaims`, `InstanceDeclaration`,
`ComponentDescription`, `KindCapabilities`, `Incompatibility`, `check_edge`,
`check_dependency`, `check_bootstrap_edge`). DrasiLib's configuration-time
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
| Binding | `persistence`, and the storage services `indexedState` and `keyValueState` | The resources bound to a slot; at the component, that its own state survives a restart |
| Scope | `stableComponentIds`, `configurationPersistence`, `reconstructible`, `secrets`, `identity`, `temporaryStorage`, `childInstanceIsolation` | The environment of the component's scope: the configuration store, the host, and the state stores, secret stores and identity providers declared in it |

The laws of the set (`provided_closure`, `InstanceClaims::with_laws`) add
what a claim implies: `outputIdentity(durable)` also provides
`outputIdentity(volatile)` and `restartableOutput`, and
`configurationPersistence` also provides `stableComponentIds`. They also add
requirements: whoever provides `configurationPersistence` requires
`reconstructible`, and a component that provides `persistence` requires
`stableComponentIds`. What a
connection provides follows the connection law (`connection_provides`): a pipe
that accepts durably, replays and applies backpressure provides `persistence`
and `replay`, and the connection provides `exactlyOnceDelivery` when the pipe
is lossless (it applies backpressure rather than dropping entries), the output
provides `outputIdentity(durable)` and either the output or the pipe provides
`replay`. A producer's replay cannot restore an entry that a lossy pipe
dropped after accepting it, so an exactly-once input behind a `broadcast`
pipe, or a `qos` pipe with `retention: pruneOldest`, is refused at the input's
`pipe` ([M1.c]: "the connection's pipe can drop entries it accepted, which no
replay restores", naming `bounded` and `qos` with `retention: backpressure` as
the lossless choices).

An output that claims no identity carries none of its own, such as a source
whose outputs carry only source replay progress, or a relay
(`OutputRelation::RELAY`), which carries its input's progress boundary forward.

`InstanceDeclaration::validate` checks a declaration against its descriptor,
and `ComponentDescription::validate` its relational facts; both return a
`DescriptionError` (`UnknownPort`, `WrongDirectionOrKind`,
`PairedBootstrapOutput`, `Claim`, `RelayWithIdentity`,
`ReplayWithoutDurableIdentity`, `DurableIdentityWithoutPersistence`). Every
claimed port must exist with the right direction, a relay output claims no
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
| Factory-built | `ComponentFactory::declare(&DeclareContext)`, which must be pure: no construction, resources or I/O. It sees configuration with secrets as placeholders and bound resources only through their claims (`DeclareContext::bound`), and applies the factory's own rules: an error carrying a `ConfigurationRefusal` refuses the configuration at the setting it names. | The steps below |
| Application component | DrasiLib declares it itself from the constructor the program supplies | The steps below, as for a factory-built component |
| Supplied (preconstructed) | `Component::claims()` and `Component::description()`, captured once when the component is registered | No factory comparison and no slot checks |
| Plugin | The plugin's `Factory::declare(&DeclareRequest)`, which runs the factory's configuration parsing and validation minus construction | The SDK checks each declaration against the kind's lists. The Host adds what it owns (the facts of the bootstrap ports, `persistence` of a delivery reaction's `delivery` slot, and the storage service of each bound slot it serves), checks the fingerprint version, the kind's lists and declared projections, validates the declaration, and refuses a delivery reaction that declares no identity-keyed input. It never interprets plugin configuration. |

A factory-built or application component's declaration is checked in these
steps (`declared_description` in
[`compatibility.rs`](../src/graph/engine/controller/compatibility.rs) and the
construction path in [`launch.rs`](../src/graph/engine/controller/launch.rs)):

1. Configuration management asks for it before it commits a change that adds
   or updates the component.
2. The graph asks again at each build. A `declare` error there is a terminal
   creation failure; an invalid declaration is `GraphError::Incompatible` in
   the creation phase, and a claim outside the kind's lists a terminal creation
   failure.
3. Each slot requirement is compared with its bound resources' claims
   (`check_dependency`).
4. After construction, the instance's `claims()` and `description()` must
   equal the declaration; otherwise creation fails with
   `Incompatibility::InstanceDescription`.
5. An update applied to a started object (`Operation::Reconfigure`) is declared
   again for the proposed configuration and compared the same way after
   `apply_update`. An in-place update that a stopped component keeps until its
   next start, and an update restored after a process restart, are applied at
   start without that comparison.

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
another store its outputs have a volatile identity. The built-in models
declare through `built_in_declaration`
([`continuous_models.rs`](../src/graph/continuous_models.rs)). In durable mode
a model requires `persistence` and `indexedState` of its store slot (`indexes`
for the middleware and transaction models, `storage` for the source time merge
model), `restartableOutput` of each input and `stableComponentIds`, and
provides `persistence` and durable outputs with `replay` and `atomicCommit`. In
volatile mode its outputs have a volatile identity and it requires nothing. The
transaction model is always durable.

Each compatibility rule has a label (`drasi_contracts::Rule`): `M1.a` to `M1.o`
for capabilities a component requires, `R1` to `R7` for relational rules such
as an activation cycle or a plugin's own refusal. A refusal prints its rule in
brackets, and the [errors reference](../../docs/reference/errors.md#compatibility-rules)
lists them all. Rule M1.h (storage services) checks each slot capability
independently. The
Host adds requirements for what it reads and writes: `indexedState` of
`processing`, `keyValueState` of `state`, `source_progress`, `input_progress`
and `delivery`. Delivery's requirement is unconditional; the other service
claims enter the kind's `mayRequire` and are declared when bound. A declared
`QueryConfig` query requires `indexedState` of `indexes`; the configuration
check uses its supplied batch handles' claims. Durable middleware, transaction
and source time merge models require `indexedState`; durable QoS, retained and
admission journals and shared-storage/shared-QoS construction check their actual
store too. An application component's `storage` slot imposes no automatic
service requirement, because the program owns its use. See the
[slot table](../../docs/reference/capabilities.md#state-store-services-and-slot-requirements).
Every current store provides both services; there is no key-value-only store.

### When the graph compares them

The same pure functions of `drasi-contracts` decide at four check points, the
ones the reference lists in
[When checks run](../../docs/reference/capabilities.md#when-checks-run). Code
comments number them differently: check point 1 is configuration, check point
2 is creation (start and build) and check point 3 is binding.

| Check point | Where | What it matches |
|---|---|---|
| Configuration | `definition::check_configuration`, run by the configuration owner for every request that changes the desired state (`Driver::check_configuration`): a definition apply, merge or preview, a partial edit, seeding, `apply_desired_state`, a snapshot restore | The **whole** proposed state: each input against its producer and connection, each slot against its bound resources, each scope requirement against the environment derived from the claims of the configuration store and of the state stores, secret stores and identity providers in the proposed state, and the host's `HostFacts`, the activation wait graph (no cycle), bootstrap pairing, one owner per `qos` channel, and the plugin's own refusal for what the change adds or updates. A component with a reference that is unset now is matched when it is built. |
| Start | `management::creation::check_start` at each start, after references resolve with this run's values | A problem of no component in particular refuses the start: an application component or store the program does not supply, a constructor for one the configuration does not declare, or a temporary store without a temporary directory. A component that does not match, for example one whose scope requirements this process cannot meet, is not created ("component … will not be created: …"), and the rest start. |
| Build | `ManagedCreationCheck`, installed on the graph, at each build, after the factory declares the instance with that build's values (`definition::check_build`) | This build's declaration against what this process provides in the component's scope; its slots and connections are matched when they are bound. A mismatch is a terminal `GraphError::Creation`: the component is not created and is reported failed. A creation-check slot that a panic poisoned fails each build the same way, with the `Poisoned` cause, instead of skipping the check, and installing the check into a poisoned slot (`Runtime::set_creation_check`) fails the instance's restore. |
| Binding | The controller's `check_edge_compatibility` (`check_edge`, the state lane's bootstrap facts and the catch-up check), `check_dependency` and the bootstrap-edge checks | Each edge and resource as it is bound, with the actual pipe; a persistent subscriber that can neither catch up nor re-read is refused with `CatchUpUnavailable` (see [Catch-up requests](#catch-up-requests)) |

A refusal at the configuration check point is a `DefinitionError` whose issues
each name their location in the definition, as a path of keys and list indices
(for example `continuousModels.late-orders.config.query` or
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

A `qos` connection whose channel keeps replay receipts (`recovery: {kind: replay}`)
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

The error names both ends, the missing capability and the rule, for example
"component … is incompatible: input '…:in' cannot be connected to output
'…:out': the input requires `outputIdentity(durable)` of the producer's
output, which provides `outputIdentity(volatile)` [M1.b]". A slot mismatch
found at construction is also a terminal binding failure that blocks the node.

In-process, an input that requires nothing is unkeyed, so the graph never
refuses an undeclared keyed input on its own; only the Host refuses one, for a
delivery reaction ("delivery reaction … must declare the delivery guarantee of
its identity-keyed inputs").

### Bootstrap edges have their own checks

A bootstrap edge connects a provider's bootstrap output to a subscriber's
bootstrap input ([bootstrap ports](#bootstrap-travels-over-bootstrap-ports)).
A data edge's state lane is checked the same way when the edge binds; a lane
the graph serves from the output catalogue offers a committed-output snapshot
(`BootstrapOutputDescription::OUTPUT_SNAPSHOT`).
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

The graph runs every component's work in tasks it owns and drives each
component through one lifecycle. This section covers those tasks and their
fairness, the difference between idle and finished, declaration, construction
and readiness, the six lifecycle hooks and their failure classification,
pausing, failures of a component's own workers, where returned failures are
recorded, and why stale work cannot act on a replacement.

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

These tasks are also what forced cancellation interrupts
([Graceful stop and forced cancellation](#graceful-stop-and-forced-cancellation))
and what a reconciliation keeps serving while it runs
([Reconciliation changes an owned topology](#reconciliation-changes-an-owned-topology)).

[`engine/controller.rs`](../src/graph/engine/controller.rs) manages
active operations and their completions. `NodeWorkBudget` in
[`engine/processing.rs`](../src/graph/engine/processing.rs) bounds continuously
ready work to 64 units per poll and requeues the **node's** waker; suspension
resets the budget. This stops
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

Strict construction rejects cycles, role, port and schema mismatches and a pipe
that lacks a capability its ports require (`PipeRequirements`) before execution.
Valid declarations can keep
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
| `ComponentHandle::wait_started` | That generation reached its running or activation boundary; for a Continuous Query, its bootstrap and its `Running` readiness | Queue drain or subscriber completion |
| `DrasiLib::start_continuous_model_by_id` for a Continuous Query | The query is ready for subscribers | That queued replay or output handoff has finished |

The registry publishes a component's configuration and read handles together
with its observed state. A private observation that arrives earlier must not release a
public wait. Dependency notifications preserve disabled auto-start and explicit
stops; they do not grant a fresh start request. Starting a component whose
`RequiresRunning` producer is stopped, such as a reaction whose query an
operator stopped, does not start that producer. The start outcome is
`StartOutcome::Blocked`: the component lists the producer in `waiting_for` and
starts when the producer starts. The caller does not wait for its startup
deadline: `ComponentHandle::start` returns `GraphError::StartupIncomplete` at
once, unless the component requires downstream readiness, and DrasiLib's start
methods report the wait as an error.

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
| `stop` | To end an activation | Joins activation work, including a partial start; the object stays restartable. `StopMode::Drain` completes in-flight work (shutdown, Stop-boundary updates); `StopMode::Abort` cancels promptly; the graph uses it only for a damaged (quarantined) generation (`slot.damage()` in [`controller/launch.rs`](../src/graph/engine/controller/launch.rs)), and the Host uses it to clean up after a failed start of a plugin that has a bound bootstrap input or committed input progress ([`proxy/lifecycle.rs`](../../components/host-sdk/src/plugins/proxy/lifecycle.rs)). An interrupted wait is not completed cleanup. |
| `dispose` | Once, at final retirement, after activation cleanup | Releases instance-lifetime resources. `reason()` is `Shutdown`, `Removal`, `Replacement` or `InitializationFailure`; `intent()` is `Preserve` or `Erase`, and shutdown and initialization failure never erase. `Replacement` with `Erase` is a Reset: the component's own state goes, and what the graph keeps for it stays. With `Erase`, erase only state this generation owns, do it first, and keep it idempotent: a failed dispose is retried with the same reason and intent (`attempt()`). Success is final. |

`passive_component_lifecycle!` implements all six hooks as successful no-ops for
components that own no instance or activation work; such a component owns
nothing, so an erasing `dispose` succeeds too. A component with some hooks of
its own lists the passive ones by name
(`passive_component_lifecycle!(initialize, pause, resume, dispose)`). Its pause
succeeds immediately, so a component using it must not run independent workers
that produce output while paused.

A hook reports a classified failure with `LifecycleError`, which carries a
`FailureKind` from the one failure taxonomy (`transient`, `permanent`,
`configuration`, `authentication`, `resetRequired`, `unsupported`,
`cancelled`). Two functions classify failures, and they do not agree:

- The graph decides whether to retry a failed operation on the same owner with
  `operation_failure_disposition` (in `lifecycle.rs`). A panic
  (`ComponentPanic`) or an interruption (`ComponentInterrupted`) anywhere in
  the chain is terminal. Otherwise the first cause it
  recognizes decides: a `LifecycleError` or `ClassifiedError` is retryable when
  its kind is `transient` or `cancelled`; a `ComponentOperationError` or
  `ComponentCreationError` carries its own disposition; graph, pipe,
  query-execution and index errors have rules of their own; and a
  `std::io::Error` is retryable for nine kinds (`Interrupted`, `WouldBlock`,
  `TimedOut`, `ConnectionRefused`, `ConnectionReset`, `ConnectionAborted`,
  `NotConnected`, `BrokenPipe`, `AddrInUse`) and terminal for any other. An
  error with no recognized cause is terminal. It does not call `failure_kind`.
- A plugin's error is classified inside the plugin by
  `drasi_contracts::failure_kind`, which gives the kind of the first
  `ClassifiedError`, `LifecycleError`, interruption, timed-out worker join
  (`transient`), `SourceFailure`, `DeliveryFailure`, query recovery refusal or
  `CredentialError` in the chain (`cause_kind` classifies one cause); otherwise
  `transient` for a transport failure (any I/O error except
  `PermissionDenied`, `InvalidInput`, `InvalidData` and `Unsupported`, or an
  elapsed Tokio timeout); otherwise none. A `CredentialError` (in
  `drasi-contracts`, re-exported at `drasi_plugin_sdk::providers::identity`)
  is `authentication` for a missing, refused or invalid credential and
  `transient` for a busy or unavailable provider. Plugin hooks return
  `LifecycleResult`, where `?` converts a plain `anyhow::Error` to that kind,
  or `permanent` when there is none; another operation's error crosses with its
  kind, or without one. The message that crosses is rendered with
  `drasi_contracts::ErrorChain`, which writes the chain as `{:#}` does but
  skips a cause that repeats the message before it; DrasiLib renders error
  chains in its logs and status the same way, so a plugin's message does not
  repeat there either. The Host restores the kind
  as a typed cause: a `LifecycleError` for a lifecycle hook, otherwise a
  `ClassifiedError` (or a `DeliveryFailure` for a reaction's classified
  delivery) inside a `ComponentOperationError`. So a lifecycle hook's failure
  is retried when its kind is, and any other operation's only when the plugin
  reports a retryable failed status: a `cancelled` one is not retried.

The same error can therefore be retried on one path and be terminal on the
other, for example an `UnexpectedEof` I/O error, an elapsed timeout or a
retryable index error. The
[Failure kinds](../../docs/reference/errors.md#failure-kinds) reference lists
where the two paths differ. Live configuration updates are separate from these
hooks; see [Live updates](#live-updates-assess-then-apply-at-a-boundary).

Besides the hooks, a `Component` must return its `descriptor()` (identity, role
and ports, unchanged for its life) and its `description()` (relational facts).
Everything else has a default: `claims()` claims nothing; `recovery_contract()`,
`query_api()`, `source_schema_reader()`, `output_readers()`,
`control_handler()` and `worker_failures()` offer nothing; `configuration()`
fails ("does not expose its configuration"); `binds_inputs()` and
`requires_readiness_confirmation()` are false; `bind_control` and
`bind_bootstrap` ignore what they are given; and `management()` is `None`. Each
role trait adds its processing method (see
[Execution roles and ports](#execution-roles-and-ports)) and hooks with
defaults: a `Source` has `admission`, `recovery_progress` and `recovery_reader`
(none); a `ContinuousModel` has `delivery_completed` (succeeds),
`has_pending_emissions` (false), `continue_transform` and `on_wakeup` (both
fail), `wakeup_source` (none) and `bind_output_destinations` (refuses
destination tracking); a `Reaction` must also declare its `completion()` and has
`batching` (none), `handle_batch` (fails), `snapshot_reader` (none; the
graph never calls it, see
[a reaction's starting state](#input-bindings-and-component-owned-resources))
and `observer_delivery` (none). A reaction whose deliveries go only to live
observers, such as the application reaction's channel or callback, returns an
`ObserverDelivery` from `Reaction::observer_delivery`, so a stop releases a
slow observer instead of waiting for it. Such a reaction keeps `handle`
cancel-safe: when it quiesces, the graph abandons an unfinished `handle`,
confirms nothing for it and hands the input over again later. A reaction with
durable obligations, such as a QoS journal or a delivery runner, must not
return one.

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
[`drasi_contracts::runtime::pause`](../../components/contracts/src/runtime/pause.rs):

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
`ActivationScope` ([`lifecycle.rs`](../../components/plugin-sdk/src/lifecycle.rs))
wraps this for components: each worker takes a gate, and `pause(&ctx)` and
`stop(&ctx)` honor the hook's deadline and cancellation. `spawn` starts a
worker as `drasi_contracts::runtime::workers::spawn_component_worker` does, in
the component's telemetry scope and under the panic observer, so the worker's
logs name the component and its panic is reported when it happens. A worker
failure is reported once, when it happens: an error a worker returns before
Stop begins fails the activation as a retryable failure through the instance's
`WORKER_FAILURE` operation (without a Host, it is logged). `stop` then logs a
failure or panic that was already reported at debug level, and succeeds. It
fails only for an error a worker returns while stopping (terminal, once every
worker is joined) or for a worker still running at the deadline (retryable:
the unjoined workers are kept, so a retried stop joins them). The SDK
transport records which instance's operation is being polled
(`observed_instance` in
[`transport.rs`](../../components/plugin-sdk/src/transport.rs)), so a worker
spawned from that operation reports to that instance. This matches the source
and reaction standards: a failure reaches the graph once, through `next`,
`HostAdmission::report_failure` for an admission source, or as status, and Stop
and Dispose never repeat it.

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

Plugin components get this automatically for workers registered through
`drasi_contracts::runtime::workers` or `ActivationScope::spawn`: the SDK
records a panic in such a worker, and the error an `ActivationScope` worker
returns before Stop, and the Host waits on the plugin's separate
`WORKER_FAILURE` operation. An in-process component reports its own through
`worker_failures`. A worker panic fails the activation; unlike a panic inside
an operation, it does not quarantine the instance. Because the failure was
reported when it happened, Stop does not report it again:
`ActivationScope::stop` succeeds, and a component that joins its own workers
logs a failure it joins at debug level and succeeds (`SseReaction::stop` in
[`sse/src/component.rs`](../../components/reactions/sse/src/component.rs)).
See the [worker-failure tests](../tests/lifecycle/worker_failures.rs).

### Returned failures belong to nodes, not the controller

`GraphError::failure_disposition` is the common classification policy of graph
errors; a component's own error goes through `operation_failure_disposition`
(see [Six lifecycle hooks](#six-lifecycle-hooks-with-typed-contexts)).
`ComponentOperationError` carries an explicit disposition and the original typed
cause through `anyhow` context. Recognized transient I/O is retryable;
unclassified errors, invalid output or protocol, corruption, failed rollback,
uncertain acceptance or acknowledgement and partial fan-out are terminal.
Retryable means eligible for recovery. It does not prove rollback or permit
reuse of an owner whose transaction or cleanup is fenced.

The graph's own errors say whose problem they are. An invalid requested
topology is `GraphError::Topology`. A broken invariant of the graph itself, such
as an exhausted identity counter, a missing binding or owner that the graph
created, or a framework service (telemetry, logging) that cannot be bound, is
`GraphError::Internal`. A lock that a panic poisoned is `GraphError::Poisoned`.
All three are terminal.

A returned component error leaves its generation failed and inspectable.
Independent branches and management continue. `Graph::start()` and
`Graph::run()` (which drives deployment and live commands without starting
components) both keep failed nodes; the `GraphRun` from `start()` completes
naturally only when finite work ends without remaining failures. Observe the failure or await a lifecycle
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
controller. This does not isolate a process abort or a memory fault, and it does
not cover every synchronous callback.

**A poisoned lock is never used silently.** `drasi_contracts::sync` (from
`drasi-core-types`) is the one policy for standard-library locks that a panic
poisoned, chosen by what the data means afterwards. Data that stays valid after
a panic, such as a cache, a published snapshot or a counter, recovers with
`lock_recover`, `read_recover` or `write_recover`. State that cleanup must still
reach, although a panic may have left it half updated, recovers with
`lock_recover_marking`, which first marks the owner damaged, for example by
quarantining it. Ownership and transactional state fail with a typed
`Poisoned` error naming the lock (`lock_checked`, `read_checked`,
`write_checked`). Exclusive access follows the same policies
(`get_mut_recover`, `into_inner_recover`, `get_mut_checked`). Nothing panics on
a poisoned lock, and recovery does not log: the panic is reported where it
happened, and a log record on every later access would only repeat it.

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

A reaction's delivery can fail for reasons the graph handles the same way for
every reaction. This section explains how a failure is classified, how the node
retries in place, what a declared permanent-failure policy does, and how
delivery runners record what was delivered.

### One failure model for every reaction

A reaction's `handle` (or `handle_batch`) can fail because the destination is down,
throttling or rejecting content. Every reaction node applies the same model, in
[`engine/reaction_delivery.rs`](../src/graph/engine/reaction_delivery.rs) and
[`engine/reaction_batching.rs`](../src/graph/engine/reaction_batching.rs). Every
reaction, batching or not, keeps its unacknowledged inputs with the component
instance in its graph-owned slot (`InstanceLease`), not in the processing
future, so a failed input survives cancellation of that future and can be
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
| An error with no `DeliveryFailure`, whatever its kind | None | Retry the same input, unless the error fails the node (below) |

Some failures mean the activation itself can no longer deliver. A panic
(`ComponentPanic`), an interruption (`ComponentInterrupted`) or a
`LifecycleError` of a kind that is not retried (anything but `transient` and
`cancelled`) fails the node instead of being retried (`classify` in
`reaction_delivery.rs`). This is a third classification, beside the two in
[Six lifecycle hooks](#six-lifecycle-hooks-with-typed-contexts): `classify`
reads a `LifecycleError` but not a `ClassifiedError`. The Host restores a
plugin reaction's delivery class as a `DeliveryFailure` and its other failure
kinds as a `ClassifiedError`, so a plugin reaction's failure of a kind that is
not retried, without a delivery class, is retried in place like any error
without a class, while an in-process reaction's `LifecycleError` of that kind
fails the node. A plugin reaction whose activation is closed or broke the
protocol (`CLOSED`, `PROTOCOL`) fails the node. The
[errors reference](../../docs/reference/errors.md#failure-kinds) states the
same rules.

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

Delivery status and registry metadata share a wake-up but track pending changes
separately. A lifecycle update can refresh the registry before the controller
handles the notification without losing the failure a shutdown drain needs.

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

A plugin delivery reaction (`PluginDeliveryReactionProxy`,
[`proxy/delivery_reaction.rs`](../../components/host-sdk/src/plugins/proxy/delivery_reaction.rs))
uses the runner only for its exactly-once inputs. Each input's declared
guarantee selects the path:

| Input guarantee | What the Host does | Where a retried input resumes |
|---|---|---|
| `ExactlyOnce` | Hands the plugin one operation at a time through the `DeliveryRunner` (`DeliveryRunner::new` for an external delivery reaction, `new_transactional` for a transactional one), whose ledger is kept in the reaction's `delivery` binding | At the first unfinished operation |
| `AtLeastOnce` | Bypasses the runner and keeps no record: it hands the operations over in order and stops at the first failure, and the destination's cursor, keyed by the producer's identity (and a volatile producer's epoch), deduplicates the redelivery. A settled skip passes as it does in the runner | At the input's first operation |

The Host also enforces a plugin delivery reaction's permanent-failure policy
(`with_description` and `enforce_policy` in the same file):

- A transactional delivery reaction supports only `stall`: its operations
  commit in the runner's own transaction, which cannot record a skip. The Host
  checks this when it constructs the reaction, not when the configuration is
  checked: one that declares `skip` fails to be created, terminally ("a
  transactional delivery reaction supports only onPermanentFailure: stall").
- Under `skip`, a permanent failure of an operation the delivery reaction did
  not settle as skipped fails the node ("delivery reaction could not settle
  this undeliverable operation as skipped; its delivery progress must be
  repaired before more input"), because acknowledging the input would leave
  unfinished progress behind.
- Under `stall`, a settled skip fails the node ("delivery reaction settled a
  skip although it declares onPermanentFailure: stall").

**A replaying producer waits for an exactly-once reaction.** When a
continuous model whose output provides `replay` feeds a `Handled` reaction's
exactly-once input over a lossless in-memory pipe (`bounded`, byte-bounded, or
ranked without dropping), the producer confirms each output
(`delivery_completed`) only once the reaction has handled it
(`confirms_on_handling` in
[`controller/wiring.rs`](../src/graph/engine/controller/wiring.rs), and the
handling tickets in [`engine/emissions.rs`](../src/graph/engine/emissions.rs)).
After a crash the producer still holds the output the reaction had not
completed, its `replay` sends it again, and the reaction's ledger resumes it:
that is how such a connection is exactly-once across a crash. The cost is
throughput: the producer handles one output at a time, bound by the
reaction's round trip and ledger writes, and a reaction that cannot deliver
holds the producer back at once. A durable pipe keeps an unconfirmed entry
itself. A crash after the destination took an operation and before the
ledger recorded it complete still repeats that operation once, with the same
delivery ID, so destinations deduplicate by it (`x-drasi-delivery-id`). A
lossy pipe (`broadcast`, or `qos` with `retention: pruneOldest`) cannot carry
an exactly-once input at all: it can drop an entry the producer already
confirmed, so the connection provides no `exactlyOnceDelivery` and the
configuration check refuses it at the input's `pipe` (M1.c; see
[Component descriptions](#component-descriptions-and-connection-checks)).

Because an unclassified error is retried, a reaction must classify content
rejections as permanent, or it will retry them forever. Callbacks and handlers
that the node retries must be idempotent for the same input. The
[reaction delivery-failure tests](../tests/pipes/reaction_delivery_failures.rs)
and [reaction batching tests](../tests/pipes/reaction_batching.rs) cover retries,
recovery, both policies and batch isolation.

## Query execution, bootstrap and scheduled work

A query evaluates changes with the shared evaluator, takes its starting state
through bootstrap and processes due work it scheduled itself. This section
covers the runtime around the evaluator, mutation integrity and source
transactions, bootstrap (the cut, bootstrap ports, current-state reads, paired
and composite providers) and scheduled work.

### The runtime wraps the evaluator; it does not replace it

`drasi-continuous-model-query` runs on the plugin SDK's stateful continuous
model runtime, which handles its storage, configuration identity, committed
input progress, bootstrap, recovery and publication, and uses shared
`drasi-query-common` helpers for the query itself. Its Host adapter binds the
processing resources and the query's read and output-catalogue facades. It is a
separately loadable continuous model, not a callback that asks the Host to
evaluate a query.

DrasiLib's own `ContinuousQueryFactory`
(`drasi_lib::graph::ContinuousQueryFactory`,
[`query.rs`](../src/graph/query.rs)) is `QueryConfig` authoring and resource
validation around a query plugin's execution factory (its `QueryConstructor`);
it evaluates nothing itself. For the query plugin, the Host supplies that
constructor (`PluginQueryConstructor` in
[`factory/query.rs`](../../components/host-sdk/src/plugins/factory/query.rs)),
which builds through the plugin's own factory: a different type with the same
name, `drasi_continuous_model_query::ContinuousQueryFactory`
([`lib.rs`](../../components/continuous-models/query/src/lib.rs)). The
in-process `ContinuousQueryModel` in the test-only `fixture` module is the
evaluator DrasiLib's own unit tests use, and hosts never select it.
`TransactionModel` is only the linear transaction container, not a second query
host or execution mode.

| Concern | Owner |
|---|---|
| Parsing, matching, aggregation, temporal functions and evaluation | The Core evaluator |
| Query definition and fingerprint, execution settings, input preparation, result projection, reset ownership | `drasi-query-common` |
| Storage profiles, producer epoch, committed input progress, bootstrap, restart replay, rebuild, recovery and the materialized output with its readers | The plugin SDK's stateful continuous model runtime ([`continuous_model.rs`](../../components/plugin-sdk/src/continuous_model.rs)) |
| Evaluator lifetime and query-specific processing | The query plugin's component |
| State store session lifetime, transaction gate, commit, rollback and cleanup | The Host or Core resource that owns the state store |
| Component tasks, routing, input and output binding, lifecycle | The graph |
| Committed deadline observation and physical clock controls | The query scheduling resource and its source |
| Subscriptions, reaction delivery and discovery | The graph's output catalogue and API facades |
| Loading, handles, bounded requests and serialization | The Host SDK and the plugin SDK and ABI |

Activation creates one evaluator through the Core `QueryBuilder`; bootstrap,
live input and due work all reuse it. Each processing operation binds the
Host's processing context for its own duration, and completion, failure or
cancellation revokes it, so a handle captured by one operation cannot act in a
later one. A persistent query releases its evaluator when it stops and rebuilds
it against recovered storage at the next activation; a volatile query keeps its
evaluator and indexes across a stop and the next start of the same object,
unless it failed. Pause is a no-op for every query. Middleware registries stay inside the
plugin library that uses them: a Rust registry in the host process cannot cross
a library boundary. The query plugin depends on the plugin SDK,
`drasi-query-common`, the query engine (`drasi-core`) and `drasi-middleware`,
never on `drasi-lib`.

The query plugin builds its evaluator with the shared query builder
(`drasi_query_common::query_builder`, over the Core
[query builder](../../core/src/query/query_builder.rs)), binding its element,
archive and result indexes and its future queue to
[`indexed.rs`](../../components/continuous-models/query/src/indexed.rs), which
reads and writes through the Host's processing context. Evaluation uses
[`QueryEvaluator`](../../core/src/query/evaluator.rs). Cypher and GQL feed the
same evaluation logic; the runtime has no private implementation of matching,
aggregation or change detection. Core's
[query adapter](../../core/src/graph/query_adapter.rs)
(`QueryExecution::try_build`, which binds an evaluator to an `IndexBundle`)
serves DrasiLib's own unit-test query model.

This gives a practical debugging split. Wrong matching or aggregation with a
correct input belongs in the evaluator and its indexes. Missing or repeated
input, wrong progress or bad publication belongs in the query plugin's
component, the stateful continuous model runtime or the graph. Do not
compensate for an evaluator bug by adding query-language logic to `run_node`.

Follow the query plugin's logic
([`component.rs`](../../components/continuous-models/query/src/component.rs),
`QueryLogic`) and the runtime's
[`engine.rs`](../../components/plugin-sdk/src/continuous_model/engine.rs) from
input preparation (`drasi_query_common::prepare_query_input`) to the commit.
With atomic publication, the default on a persistent store, the evaluator's
index changes, the output rows, the retained result changes and the committed
input progress commit in one Host processing operation. The
current rows answer "what is true now?"; the retained history answers "which
result changes can a subscriber replay?". Both belong to the one materialized
output ([`output.rs`](../../components/plugin-sdk/src/continuous_model/output.rs)),
and neither substitutes for the other.

A query output's logical position also differs from its retry transport
position. The engine stages each output port's transport sequence with the
commit and, after a restart, delivers committed but unconfirmed output again
(restart replay). A crash after commit must replay output rather than evaluate
the same input again against already-updated state.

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
relationships and fixed chains are supported. The builder also refuses a
`MATCH` in a query part after the first (`UnsupportedFeature`, "MATCH after
WITH"), because only the first part's `MATCH` is solved, and both parsers refuse
`SET` and `DELETE`: a Continuous Query only reads the graph (the Cypher
parser's error names the clause, "no SET clause: a continuous query is
read-only"). Open reports of other matching problems in the
[remaining-work list](computation-graph-remaining-work.md) are investigations,
not evidence that variable-length execution is available.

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
alone do not change processing identity. Both assembly paths, a definition
entry and a `QueryConfig`, share this configuration and fingerprint. Incompatible stored identities fail as
`ConfigurationChanged`, with no automatic migration. An explicit reset or
rebootstrap must still preserve pending delivery obligations. Changing source
clocks, or correcting a value with an older timestamp, needs an explicit
upstream ordering policy, not a bypass of the guard.

The [mutation integrity tests](../tests/queries/mutation_integrity.rs)
exercise RocksDB rollback and reopen, input checkpoints, independent result
models and rejection of incompatible stored identities.

### A source transaction is more than a vector of changes

A batch that is not a complete source transaction keeps its per-change
evaluation behavior. An explicitly
complete source transaction carries framing, identity, a commit position and
admission limits. `SourceTransactionBuilder` cannot publish an unfinished or
failed assembly. It produces **one graph-change envelope containing standard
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
for framing and limits, then `QueryEvaluator::evaluate_input_batch::<true>` in
[`query_adapter.rs`](../../core/src/graph/query_adapter.rs), which the query
plugin calls, and
[`transaction_projection.rs`](../../core/src/query/transaction_projection.rs)
(`transaction_results`) for result consolidation. The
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

The plugin SDK's stateful continuous model runtime, which the query plugin
runs on ([`continuous_model/engine.rs`](../../components/plugin-sdk/src/continuous_model/engine.rs)),
applies this boundary. Dropping a snapshot stream requests cancellation, but
query cleanup must still await the provider's `stop` before releasing storage.
The rows are not one fictitious source transaction.

Completed bootstrap is reused when the recovery contract permits it; a clean
restart does not always rescan. `has_pending_snapshot` requests an additional
prepared snapshot, for example for a subscription without a
checkpoint. In-process providers default it to false; durable providers
implement it explicitly. Initial bootstrap and explicit reset request a snapshot
regardless. A volatile subscriber's inputs refresh its view as described in the
[chain startup case](#a-query-chain-needs-a-starting-view-as-well-as-a-live-edge).
Preparation permits one snapshot and keeps cleanup ownership across
cancellation.

### Bootstrap travels over bootstrap ports

In the graph, bootstrap travels over its own ports and pipes, separate from live
data: a data edge's state lane, or the relationship from a bootstrap provider
to its subscriber's `bootstrap` input. A port's `PortKind` is `Data` or `Bootstrap`. Bootstrap ports may stay
unconnected, never take part in data admission or live delivery, and connect only
to other bootstrap ports. Their conventional names are `bootstrap` for the input
and `snapshot` for the output (`BOOTSTRAP_INPUT_PORT`, `BOOTSTRAP_OUTPUT_PORT`).

| Component | Bootstrap ports |
|---|---|
| Bootstrap provider (`ComponentRole::BootstrapProvider`) | One `snapshot` output and no data ports |
| Source | A plugin source has a `bootstrap` input for its provider and a `snapshot` output for its subscribers (the Host adds both, `FactoryMetadata::bootstrap_ports`); a built-in source declares its own: the configuration-changes source has only `snapshot`, and the application source has none |
| Query | A `bootstrap` input and a `snapshot` output |
| Continuous model | A `bootstrap` input when it declares provider-driven initialization (`Capabilities::provider_bootstrap`); a `snapshot` output when it registers output snapshots that are not projections of an input |
| Reaction | A bootstrap input for each snapshot input (`Capabilities::snapshot_inputs`): `bootstrap` for a single one, otherwise `bootstrap.<port>` |

**Sessions are addressed.** A subscriber asks each producer connected to its
bootstrap input for one snapshot by sending a typed `BootstrapRequest` control
notification upstream. The request carries a session ID, the subscriber and its
origin, the ports of the edge, whether the subscriber is persistent, any saved
state, whether it resumes, the labels the subscriber reads, and, when it
returns, the cursor to replay after (`replay_after`) or to catch up after
(`catch_up_after`). The producer
replies only on the bootstrap edge to that subscriber
([`BootstrapPorts`](../src/graph/bootstrap/ports.rs)): a begin marker,
the records, optional `State` markers from durable providers, and exactly one
complete marker (with handover watermarks and optional completion state) or
failed marker. Every marker carries the session ID, so a subscriber ignores data
from sessions it no longer waits for. A session reports at most 256 watermarks
(`MAX_BOOTSTRAP_SESSION_WATERMARKS`), and its complete marker must encode within
`MAX_BOOTSTRAP_COMPLETION_BYTES`, 2,162,688 bytes (65,536 + 256 × 8,192):
with maximum-size (64 KiB) positions, only about 32 watermarks fit. The
sender refuses a larger completion (`BootstrapMarker::validate`, which
`to_control` calls: "bootstrap completion encodes to more than … bytes"), so
its subscriber never receives one it cannot decode. The protocol is in
[`session.rs`](../../components/contracts/src/bootstrap/session.rs).

**State lanes.** When bootstrap is enabled and a query has neither a local
provider (`bootstrapProvider`) nor an application-supplied one
(`query_bootstrap`), each input's starting state travels on that input's
state lane: a point-to-point bootstrap session pipe of 64 envelopes that
belongs to the data connection, not a separate relationship
([`engine/state_lane.rs`](../src/graph/engine/state_lane.rs)). The graph binds
it with every data edge, however the edge was declared, and
`StateLane::resolve` decides how it is served:

| Producer output | How its current state arrives |
|---|---|
| Registers a snapshot reader with a cut: a query's or stateful continuous model's materialized output, or a projection of one that keeps its cut | The graph reads the output through the output catalogue (`OutputHandle::current_state`, or `replay_after` for a returning persistent subscriber) and streams it on the lane (`materialized_session` in [`bootstrap/serve.rs`](../src/graph/bootstrap/serve.rs)), before the component's own control handler sees the request |
| A source with a provider on its `bootstrap` input | The source's `BootstrapRelay` answers on its `snapshot` port with the provider's records and the source's handover boundary |
| A source with no provider, or an output with no state port | No lane: the subscriber starts empty and follows changes |

An input whose initial state is disabled, a query with a seed of its own (a
local provider or an application-supplied snapshot), and an edge that is itself
a bootstrap relationship get no lane.

A persistent query refuses input from a volatile producer unless the
connection keeps what the producer sent: a volatile producer, or a volatile
producer behind relays, is accepted when the input's connection provides
`persistence` (`StartContext::persistent_connections`). The graph's read of a
materialized output refuses a persistent subscriber's session from a volatile
output ("persistent bootstrap from a volatile output"), and input processing
checks every envelope (`GraphInputProgress::validate_durability`). A
hand-wired `ComponentBatch` gets a state lane on each data edge as any graph
does; disable initial state on an edge, or attach a query-scoped provider, to
choose otherwise.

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
  Without a provider it refuses the session ("current state is unavailable: no
  bootstrap provider is bound"); the graph binds no state lane to such a
  source, so its subscribers start empty and follow changes. It defers
  requests that arrive before the source's activation has bound its provider
  input, so a subscriber that starts first cannot complete an empty bootstrap.
- `BootstrapSnapshotServer` answers sessions on a component's `snapshot`
  output from its committed output snapshot or retained suffix; the Host binds
  one for a plugin continuous model that registers output snapshots. A state
  lane the graph serves from the output catalogue never reaches it. The
  completion carries the output cursor as its watermark and no state.

**First start and late subscribers.** On a plugin source's very first start,
with no saved live position (`StartContext::fresh_start` in the SDK), the
Host's source proxy holds its live changes (`BootstrapRelay::hold_live`)
before the first `next` and releases them only after the first relayed
session completes. Subscribers added later get their own session and boundary while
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

**Local providers.** A subscriber bootstraps either from its inputs' state
lanes or from exactly one local provider connected to its own `bootstrap`
input. A local provider (`bootstrapProvider` in query configuration,
`Query::with_bootstrap_provider` in Rust) is exclusive: the query never asks its
inputs, and bootstrap must be enabled. A provider that uses its served source's
namespace needs exactly one served source
([bootstrap edge checks](#bootstrap-edges-have-their-own-checks)).

**Labels.** A continuous model declares the node and relation labels it reads
(`ComponentDescription::bootstrap_labels`), and every bootstrap request it
makes over its connected inputs carries them in `BootstrapRequest::labels`
(for a plugin, the Host's `bind_graph_bootstrap` in
[`proxy/bootstrap_control.rs`](../../components/host-sdk/src/plugins/proxy/bootstrap_control.rs)).
A declared query's labels come from its query text and inputs
(`configuration::bootstrap_labels`, through `declared_labels` in
[`query.rs`](../src/graph/query.rs)); a query whose middleware or input
pipelines can rename or derive labels, or that matches an unlabeled node or
relation, declares none, and no labels asks for everything. Relays forward the
labels unchanged, and providers select by them.

**Assembly.** A configured pipeline connects a `bootstrapProvider` to the
query's `bootstrap` input with a seed relationship
(`PipelineBuilder::seed_relationship`, a bounded pipe of 64 envelopes,
[`pipeline.rs`](../src/graph/query/pipeline.rs)); every other input is a data
edge whose starting state travels on its state lane, also a bounded pipe of 64
envelopes, so provider memory stays proportional to one batch. An
application-supplied snapshot (`PipelineBuilder::query_bootstrap`) is bound as
the query's `bootstrap` resource; it is the query's component-wide seed
(`ComponentDescription::local_seed`), so its inputs carry only live changes.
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

The view travels as `ChangeEnvelope`s in the port's schema, each a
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
subscribers: its session has its own retention budget (the input's
`policy.bootstrapWindow`, `maxEnvelopes` and `maxBytes`, by default 1,024
envelopes and 16 MiB), and exceeding it fails
that subscriber's start, naming the edge and the budget, while the others
continue. A subscriber that needs one consistent cut across its state-bearing
inputs declares it with `ComponentDescription::with_shared_input_cut`; binding
then refuses two independent snapshot inputs before either scan starts. Inputs
without that declaration get a cut per input, not a global snapshot.

Every stateful continuous model plugin, the query plugin included, runs on the
plugin SDK's
[`continuous_model`](../../components/plugin-sdk/src/continuous_model.rs)
runtime: storage, configuration identity, producer epoch, committed input
progress, bootstrap, restart replay, rebuild and the materialized output with
its readers are shared, and an implementation supplies only how a batch
updates its state and which output changes it produces (`ContinuousModelLogic`).
DrasiLib's built-in middleware, transaction and source time merge models keep
their own state and recovery (see
[Stateful processing outside a query](#stateful-processing-outside-a-query)).
With `autoReset`, when
retained history is insufficient on its single graph input and a dependent
follows its output, the model can rebuild from a new view of the **same
producer epoch**: it stages at most 1,024 batches or 16 MiB privately
([`rebuild.rs`](../../components/plugin-sdk/src/continuous_model/rebuild.rs)),
then installs the rebuilt state, the new cut and one keyed difference against
its old output in a single output transaction before anything is published. If
the scan, binding or transaction fails, the old state stays intact; `strict`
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
`HostServices::bootstrap_coordination` together with `source_progress`, and
without `component_state` (`HostServices::validate` refuses component state
beside coordination); it may declare on-demand `credentials`. The Host creates
the library's coordinator, a `PluginSourceBootstrapResource`, from the
source's own port view through the library's `bootstrap_coordination`
extension (`drasi_plugin_bootstrap_coordination`), and keeps it for the
source's lifetime. The coordinator constructs the source
(`PluginSourceBootstrapCoordinator::create_source`) with the same view and the
same `ServiceBindings` that `create` would receive, on-demand credentials
included when the graph binds an identity, and serves any subscriber the graph
found on the source's edges with that subscriber's actual progress owner
(`QuerySourceProgress::subscriber_progress`). The SQL Server source uses those
credentials to renew its identity before each later connection, paired
snapshots and catch-ups included. There is no coordinator resource
to declare and no application database service.

Every bootstrap factory is registered as a `BootstrapProvider` component
factory. A paired provider node is connected to the source's `bootstrap` input,
and its `source_progress` dependency lists one progress resource per
bootstrapping query. For each session, the node opens a provider from the served
source's coordinator, bound to the requesting query's progress owner. The
source's ID, implementation, resolved configuration and instance and graph scope
must agree with the coordinator's, and the SDK checks once, when the
coordinator opens the provider, that it serves the subscriber whose progress
it is bound to, in the coordinator's instance and graph
(`SubscriberScope::of_subscriber(..).validate` in
[`export/bootstrap_coordination.rs`](../../components/plugin-sdk/src/export/bootstrap_coordination.rs)).
The provider uses the source's own settings, selects only elements with the
session's labels, runs through PREPARE, SNAPSHOT, NEXT, COMPLETE and STOP, and
keeps query-owned initialization state. The source
relays each session to its subscriber and adds its handover boundary.

`SourceBootstrapProgress` supplies the source's port view (`SourceProgressView`);
that view stays active under the coordinator's lifecycle, including before the
live source is ready. `SourceBootstrapLiveProgress` is the source's separately
activated live binding. The Host checks owner identity, and the SDK checks that
the source and the provider return their negotiated views. Matching IDs or
paths are not enough. Constructors do no reads, subscriptions or network I/O.

Exported-instance ownership belongs to the SDK; worker, client, snapshot and
live leases stay in the database engine. Cleanup obligations survive dropped
handles in bounded state records without owner-reference cycles. A failed or
cancelled START or STOP cannot authorize a new source or provider. A stopped
provider can be superseded while its old handle remains, but only after the
replacement's construction and its progress-view and scope validation succeed; a rejected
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
state must share the same local progress owner. Neither same-named progress readers nor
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

A program builds a composite and attaches it as one provider: to a hosted
query with the Host SDK's `PluginComponentProxy::bind_bootstrap_provider` (see
the [composite bootstrap test](../../components/host-sdk/tests/query_plugin/durable/bootstrap/composite.rs)),
or as a `QueryConfig` query's application-supplied snapshot
(`PipelineBuilder::query_bootstrap`). The
[PostgreSQL/HTTP test](../../components/host-sdk/tests/postgres_http_bootstrap.rs)
composes two providers without a composite, each on its own source's
`bootstrap` input.
This adds no execution ABI or envelope schema and does not turn an HTTP snapshot
into a durable or globally atomic snapshot protocol.

### Timer notifications do not own scheduled work

Temporal evaluation stores due work in the query's future queue. Something must
tell the query that work is due, and there are two ways:

- **A definition's query**, like every stateful continuous model on the plugin
  SDK runtime, is woken by its runtime. After each commit the runtime asks the
  query for its next due time (`QueryLogic::next_due`, which peeks at the
  future queue) and publishes it to a `CommittedSchedule`; the graph polls the
  model's `wakeup_source()` and calls `on_wakeup` when the time comes, which
  reach the runtime's `PluginWakeups` handler (`wakeups()` in
  [`continuous_model/component.rs`](../../components/plugin-sdk/src/continuous_model/component.rs)).
- **A `QueryConfig` query** gets a `QueryScheduledSource` helper on its input
  ([`scheduling.rs`](../src/graph/query/scheduling.rs)). It observes a
  read-only committed view of the queue and emits a hint that work is due. A
  definition generates the same helper for a component whose factory declares
  a `scheduling` slot, and refuses one whose input needs ranked order
  ([`compile/generated.rs`](../src/definition/compile/generated.rs)).

Neither notification removes the work itself. The query transaction pops due
work, evaluates it and commits its removal with the resulting state and
output. If a notification is lost, the work is still
stored; if one is duplicated, it cannot repeat a committed removal. If
evaluation rolls back, the due work must remain recoverable.

Scheduled hints have their own kind and transport progress and must not advance
live source checkpoints. They are identified by their control kind, never by a
reserved source name, so a real source named `__future_queue__` stays valid.
Source time, timer due time and the local time used to wait are distinct. Timer
sleeps periodically recheck the wall clock. The shared `CommittedSchedule`,
`FutureWakeup` and `PhysicalClock` types live in `drasi-contracts`.
Continuous model test controls (`test-support` feature) fence due-work
processing and immediate output confirmation, not unrelated downstream effects.

For a definition's query, follow `QueryLogic::due` in the query plugin's
[`component.rs`](../../components/continuous-models/query/src/component.rs),
which calls `QueryEvaluator::evaluate_next_future_observed`
([`query_adapter.rs`](../../core/src/graph/query_adapter.rs)), and the SDK
runtime's `on_wakeup`; for a `QueryConfig` query, start in
[`scheduling.rs`](../src/graph/query/scheduling.rs). The
[temporal-retraction scenarios](../../shared-tests/src/use_cases/temporal_retractions.rs) and
the scheduling cases in the [query fault tests](../tests/queries/query_faults.rs)
protect this ownership.

Continuous models other than Continuous Queries can negotiate `scheduled_processing` with indexed
processing, committed input progress and wakeups. The borrowed
`HostProcessingContext` requests, replaces, cancels, claims and completes
work, and the `HostScheduling` that `processing.scheduling()` returns, when the
factory negotiated scheduling, supplies the graph wakeup hook
(`wakeup_source()`). The mailbox, the future queue and the core transaction
(`drasi_core::graph::Transaction`) remain the owners.
Only committed deadlines are observed, stale incarnation tokens are rejected, and
a successful claim needs explicit completion.

A test control that names any other continuous model reaches it through
`Component::bind_test_support` at each start ([`test_clock.rs`](../src/graph/test_clock.rs)).
The Host proxy serves the control's time as the model's `PHYSICAL_TIME`, takes
its wakeups only from the control, and completes a drain at the committed head
of the model's output replay reader. A model without host-owned processing,
committed input progress, wakeups, continuations and an output replay reader,
or one using the scheduled-processing service, refuses the control before
replacing its production clock or wakeups. The control's requests fail with
the reason. Clock, session and observation are selected for each activation:
stop/rename/start takes the new name's control, or restores production time
and wakeups when the new name has no control, without reconstructing the object.

This service requires a complete atomic persistent bundle and process-restart
durability; RocksDB is the qualified backend, not no-op memory or an independent
non-atomic writer. The
[loaded scheduling fixture and restart cases](../../components/host-sdk/tests/scheduling/main.rs)
cover both Tokio runtimes. They do not establish a pipeline that mixes queries
with other scheduled continuous models, or exactly-once external delivery.

## Reading state without running another query

A query's results, as a reaction reads them, are a presentation over the
query's own state. Generic
output readers extend that idea to any source, continuous model or query output that
supplies a provider. Reading never starts another evaluator, and offering a port
does not require a second materialized view.

### Choose the read or subscription by the promise it makes

| Need | Interface | What not to infer |
|---|---|---|
| Future notifications only | A reaction connected to the output | That existing rows are loaded |
| Current query answer and live changes | A reaction with a snapshot input | Completed external effects |
| Generic snapshot followed by available retained history | `OutputHandle::catch_up` | A gap-free subscription to future output |
| Disposable generic current-plus-live view | `OutputHandle::snapshot_and_follow` | Crash-durable retention |
| Per-operation handling recovery | `DeliveryRunner` with a completion-capable handler | Whole-batch or remote exactly-once execution |

`graph::QueryResultSnapshot` contains a query's current full result nodes, the
projector (dataset and label, present even when empty), the sequence and the
generation. Its current rows and its retained history answer different
questions, with different capacities and lifetimes (see
[The runtime wraps the evaluator](#the-runtime-wraps-the-evaluator-it-does-not-replace-it)).

### Snapshot first is not automatically snapshot plus live

**Case: a viewer connects while output changes.** Reading rows and only then
subscribing loses updates between those two actions. A reaction's snapshot
input establishes its live input first, reads the starting state and skips the
overlap. A snapshot through logical output 42 already covers queued
outputs 41 and 42; the viewer installs that snapshot and cursor and starts
applying 43. Retained history can repair supported lag; missing history is an
error, not permission to ignore it.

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
not lose an item. Stop, reset and replacement retire old leases.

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

Start with [`catalogue.rs`](../src/graph/output/catalogue.rs), the plugin
SDK's materialized output
([`continuous_model/output.rs`](../../components/plugin-sdk/src/continuous_model/output.rs)),
which a query and every other stateful continuous model on that runtime serve
their snapshot, follow and replay readers from, and
[`runtime/graph_query.rs`](../src/graph/runtime/graph_query.rs). Query-common's
`QueryOutputProvider`, `QueryOutputOwner`, `QueryOutputState` and
`QueryResults` (in `query_output.rs` and `query_state.rs`) back only
DrasiLib's test-only query model.
[Read transport limits](#output-read-services) are separate from
the in-process provider's limits.

## Stateful processing outside a query

Some state belongs to components other than queries: the middleware on a query
input, the middleware components and the transaction model. This section
covers how input-local middleware is selected, what the middleware components
keep, and why a linear transaction is one component.

### Input-local middleware trusts bindings, not event claims

A query input's `pipeline` names the middleware that runs on that input.
Because a query can subscribe to any producer's output, the immediate producer is not
necessarily the element's original source. `bind_inputs` captures the trusted
mapping from `(input port, stream)` to producer scope: an edge resolves to its
immediate component. Snapshot providers supply trusted origins too.

For example, `inventory -> normalize -> query` may still carry elements in the
`inventory` namespace. Query-local middleware for `normalize` must not be
selected by that namespace, or by an inherited annotation that claims a
different producer. Preserve element namespaces while selecting the pipeline
from the input binding the graph resolved. Follow `bind_inputs` and `evaluate`
in the query plugin's [`component.rs`](../../components/continuous-models/query/src/component.rs),
then `QueryInputBatch::with_optional_input_scope` and
`QueryEvaluator::evaluate_changes_with_input_scope` in `drasi-core`: the
Host-selected scope replaces the element namespace for pipeline lookup
only.

### The middleware model retains the state needed to interpret changes

Three components run middleware outside a query:

| Component | Kind | State | Stages |
|---|---|---|---|
| DrasiLib's built-in middleware model (`MiddlewareModel`) | `drasi.continuous-model/transactional-middleware` | Previous elements, committed with input progress and output in durable mode | Those in the host's middleware registry (`linked_middleware_registry` in the Host SDK: the `drasi-middleware` stages the build enables) |
| Continuous Middleware | `drasi.continuous-model/middleware` | None: its output's current state is its input's, transformed on read | `decoder`, `map`, `parseJson`, `promote`, `relabel` |
| Continuous Middleware | `drasi.continuous-model/stateful-middleware` | Its transformed current state, materialized on the plugin SDK runtime | The same five |

The Continuous Middleware plugin refuses `unwind`, which reads stored element
images, and `jq`, which needs the system libjq; a Continuous Query runs both
(`jq` only in builds with `middleware-jq`). See the
[plugin's README](../../components/continuous-models/middleware/README.md).

The middleware model reuses the middleware registry and runner; it is not a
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
processing failures still error. `relabel`, `decoder`, `parseJson` and
`promote` forward removals and replacements. `decoder`, `parseJson` and
`promote` pass through, unchanged and without error whatever their `onError`,
an update that neither sets nor removes their source property (for `promote`,
the top-level property its path reads); an update that removes it makes
`decoder` and `parseJson` remove their output as well. `unwind` is the stage
that uses retained previous elements: it selects an update's children from the
previous parent merged with the update, so an update that omits the array
keeps the children, and one that removes it selects none. Do not add retained
state to `map` or `jq`.

The separate Continuous View (`drasi.continuous-model/view`) reconstructs
complete input images and applies its declared stateless middleware, the
pipeline it shares with the Continuous Middleware
(`drasi.continuous-model/middleware`), once to each affected final input. It
keeps its output associations, so filtering, removed children and key changes
retract the previously emitted images without rerunning historical mapping.
A rejected envelope leaves its state unchanged.

For example, a `map` rule emits an event when `quantity < 5`. It can emit an
update at quantity 3 and ignore a later event at quantity 8. Ignoring that event
does **not** emit a deletion of the earlier output. A Continuous Query
maintaining `WHERE quantity < 5` can retract the result because it owns the
indexed prior state, and the view component can do the same for its configured
projection. The view runs on the same stateful continuous model runtime as the
query: with a persistent state store its state and output survive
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
their state and output or neither does. Connecting two stateful
continuous models with a durable pipe gives two recoverable commits, not that atomic
boundary.

Participants cannot keep mutable business state in fields on `self`, start
workers, perform external effects or commit independently. A step error can roll
back indexed state; it cannot roll back an HTTP request that was already sent. A
continuous model whose factory is not a transactional step
(`ComponentFactory::transactional_step`) does not become a safe participant
through a configuration flag. Steps are not graph nodes, so their telemetry is
attributed to the owning transaction.

[`transaction.rs`](../src/graph/continuous_models/transaction.rs)
contains the linear container;
[`component/transaction.rs`](../src/graph/component/transaction.rs) scopes step
state. The [transaction model tests](../tests/transactions/transaction_model.rs)
cover rollback, output replay and interrupted replacement.

## Recovery is a chain of completion boundaries

Recovery relies on each owner on a data path (a source, a query, a pipe, a
subscriber) keeping its own record of what it has done. One owner's record
proves nothing about another's: a source's WAL position does not prove that a
query processed the change, and a query checkpoint does not prove that a
reaction delivered it. The table lists each record and what it proves.

| State or progress | What it proves |
|---|---|
| Source WAL or journal and source position | Source-defined accepted or replayable history, subject to its retention contract |
| Query indexes and committed input checkpoint | This query processed that logical input; the answer may be unchanged |
| Query live-result state and output sequence | The current rows and the logical result batches produced |
| Query outbox and pending delivery | Committed output available for replay or handoff without evaluating again |
| Pipe journal and its subscriber cursors (each subscriber's persisted read position in the journal) | That channel's retained acceptance and handling obligations |
| Graph-owned handled-input progress | Successful local processing, forwarding, continuations and completion hooks |
| Subscriber checkpoint or `DeliveryRunner` ledger | That subscriber's explicitly recorded result or operation completion |

These positions advance at different rates and have different identities. There
is no universal cross-query completion counter. To prove completion for a test or
an operation, first establish a finite input boundary, then inspect the query and
each required subscriber owner at its own boundary.

The subsections follow that chain. The first cover the owners' own
boundaries: a state store's transaction, the crash points between accepting,
processing and effects, retained and multicast pipes, admission and replay
receipts, shared storage and subscriber completion. The rest cover how a
producer resumes from what its subscribers saved: port views, position
policies, volatile edges, catch-up requests and the graph-owned handled-input
progress of volatile components.

### A state store must prove a usable transaction boundary

An `IndexBundle` contains the evaluator indexes and optional
checkpoint, output-history and live-result writers. The state store that
creates it (`StateStore::create_indexes`) states which resources take part
in its session transaction. Putting unrelated writers behind
similarly named resources does not make their updates atomic.

[`core/src/graph/indexes.rs`](../../core/src/graph/indexes.rs)
validates participation and constructs the atomic-result capability.
[`operation.rs`](../../core/src/graph/operation.rs) owns serialized
transactions, rollback and fencing. State stores remain responsible for honoring
their participation and storage-survival declarations.

An interrupted operation, or a failed commit acknowledgement, may have changed
storage even though the caller did not see success. **Fencing** means rejecting
further work on that owner until cleanup or reconstruction resolves the
uncertainty. It is safer than treating every error as a confirmed rollback, and
it is why stateful components need cancellation guards, not just an
`if result.is_err()` branch after an awaited operation.

A query on a memory store gets memory indexes and a no-op session controller,
and no persistent machinery. Its checkpoints, which let its sources confirm
progress within the process, are in memory too: a `QueryConfig` query's inline
memory store includes an in-memory checkpoint store (`MemoryQueryProvider` in
[`pipeline.rs`](../src/graph/query/pipeline.rs)), and for a definition's query
the Host's volatile processing profile keeps one
([`processing/progress.rs`](../../components/host-sdk/src/plugins/processing/progress.rs)),
because drasi-core's `InMemoryStateStore` has none. A persistent query requires
persistent checkpoints, an outbox and live results that take part in one
session transaction for atomic publication; the interfaces alone are not
enough.

Explicit non-atomic publication cannot satisfy an atomic-output claim. Its
persistent output path marks pending publication and refuses unfinished state on
recovery rather than presenting a stale answer as current. Reset and
deprovisioning propagate unsupported-cleanup errors; stored output carries its
producer identity, and reset markers carry their generation. These rules live
in the plugin SDK's stateful continuous model runtime
([`non_atomic.rs`](../../components/plugin-sdk/src/continuous_model/non_atomic.rs),
[`recovery.rs`](../../components/plugin-sdk/src/continuous_model/recovery.rs))
and the Host's processing service
([`processing/reset.rs`](../../components/host-sdk/src/plugins/processing/reset.rs));
`pipeline.rs` only selects a `QueryConfig` query's publication mode.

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
outputs, or a way for its subscribers to read it again: a query's inputs are
in-memory pipes (a ranked queue for a `QueryConfig` query, a bounded pipe by
default in a definition), so a
[chained persistent query](#chained-persistent-queries)
resumes by asking its upstream to replay retained output.

Likewise, a reaction's completion declaration (`ReactionCompletion::Accepted` or
`Handled`) describes what its successful handler proves. A retained pipe cannot
upgrade an acceptance-only plugin to completed handling. The
[recovery-contract tests](../tests/recovery/recovery_contracts.rs) exercise
those mismatches.

### Retained and multicast pipes make obligations explicit

A bounded FIFO releases capacity on receipt. A lossless retained journal must
keep data until handling is acknowledged. QoS multicast extends that to one
append with independent subscriber cursors: the slowest required subscriber can
keep old data retained. A subscriber cursor is the journal's persisted read
position for one subscriber (`Cursor` in [`qos.rs`](../src/graph/pipe/qos.rs));
it is not an `OutputCursor`.

Temporary disconnection is not subscriber retirement; otherwise a slow subscriber
that reconnects would silently lose its backlog. Only `retire` releases a
subscriber's obligation; the graph calls it when the edge is removed
(unsubscribing), unless a graph-level removal (`GraphControl`) keeps the
subscriber's data; a DrasiLib deletion always erases it. Subscribing the same edge again later is a fresh start from its
new `SubscriptionStart`, never the retired position. Lossy retention and gap skipping are explicit
policies, and skip diagnostics must follow confirmed subscriber cursor
advancement, not a cancelled attempt to advance it.

Subscribers come from edges, not from the channel definition. Each
`QosPipeConfig` carries its subscriber and `SubscriptionStart`; before
`construct_pipe` binds an edge it awaits `PipeProvider::subscribe`, which
creates a missing subscriber cursor from that start under the channel's state
lock and persists it, so the cut is exact against concurrent appends. An
existing subscriber cursor is never moved; a retired one is replaced by a
fresh one. Because the
definition and the resource recipe do not list subscribers, adding one
rebinds only its own new edge: no sibling rebinds, no admission or replay
resource is replaced, and the producer is paused at most, never restarted.
The subscription tests in [`engine/tests.rs`](../src/graph/engine/tests.rs)
prove this, and the erasing removal, on a running producer.

For example, alerts has handled output 42 but audit is still at 39. A lossless
shared journal may have to keep 40 to 42 for audit and eventually block new
publication. Restarting audit resumes its subscriber cursor; removing its socket or read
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
`RESOURCE_EXHAUSTED`, without using up the event's sequence number, so the
client retries it. `admit_message` and `admit_message_wait` take an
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

Producers that record their output destinations (`bind_output_destinations`)
also persist which ports, subscribers and journals those destinations are.
While output is pending, silently changing one would erase an obligation.
[`bindings.rs`](../src/graph/output/bindings.rs) pins those
identities. Replacing a subscriber's configuration under the same destination
identity neither creates a new obligation nor erases the old one.

Durable admission journals keep accepted input until every required
subscriber's cursor in the journal has passed it. Register each subscriber's
resume position before reading history, and keep pruning ownership through the
storage operation; cancelling a stop waiter must not abandon a prune. A journal head
describes committed storage, not an allocated but uncommitted sequence. A
positive head with no requested history is a gap, never a successful empty
replay.

### Shared storage removes one commit gap, not every gap

`SharedStorageGroup` places one processing owner and its participating QoS
journals in one proven storage transaction. The producer reserves journal
capacity before entering the transaction, then commits state, input progress,
saved output and journal appends together.

Waiting for capacity must not hold the transaction gate, because subscribers may
need that gate to acknowledge and release capacity. Once processing begins, the
lock order is **group transaction gate, then channel state**, including paged
reads and refills. Reversing it introduces a deadlock that functional
tests may miss.

An uncertain shared transaction fences the group and wakes blocked users with
errors. Healthy producer quiescence is different: subscribers may still drain.
The group is not a transaction across arbitrary queries, state stores or
remote systems; separately stored branches keep their own handoff gap.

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
a reaction that did not request it: every other reaction acknowledges its
own inputs.

Finally, `assess` in [`engine/recovery.rs`](../src/graph/engine/recovery.rs)
walks the contributing paths to a requested subscriber and checks their contracts,
transport policy, progress ownership and storage survival. It validates a
requested guarantee; it does not activate missing recovery services. A durable
index alone cannot repair a source that cannot replay.

<a id="producer-port-views"></a>

### Producer port views

A **port view** is the graph's summary, for one producer, of how far its
subscribers have saved their progress (`QuerySourceProgress::port_view`). A
producer uses it to resume, to release upstream history (a PostgreSQL source
confirms WAL from it) and to number new changes above everything it has already
sent. A plugin source gets one through its `source_progress` service, which
the Host creates for any factory that declares it; any other producer binds
one with `ComponentRecovery::with_port_progress`. A source whose
`source_progress` binding is not its own port view in this graph is refused
("source progress must be the source's own port view in this graph"); for any
other producer the graph keeps a view only when it is the producer's own.
Subscribers are found through **stateless relays**, continuous models that keep
no state and relay their input's progress (defined exactly in
[A producer declares how its positions compare](#a-producer-declares-how-its-positions-compare)).
The graph keeps the view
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
volatile). A **stateless relay** here is a continuous model with
`ProcessingRecovery::Stateless` (or `StatelessWithWakeup`) and relayed output
progress that owns no input progress. A subscriber added after its producer
started is bound the same way. A component's Start binds its input and output
edges again, so a replacement instance is bound too, and the same producer and
policy may bind again on a new path.

Each path is bound on its own, so a subscriber reached directly and through a
relay sees each change once on each path, and the two paths advance at their
own rates. What the subscriber keeps depends on whether the producer declares a
policy:

| Producer | Key of a direct edge | Key of a path through relays | How the port view folds the path in |
|---|---|---|---|
| With a position policy | The policy's key | A `SourceProgressKey::Path { producer, streams }` entry (stored as `CheckpointKey::Path`) holding the producer's positions | The view takes the oldest of the subscriber's entries |
| Without one | The producer's own numbered stream (or source) | A `Path` entry ordered by the producer's own output numbering: its declared logical progress, its own source sequence when the change's source metadata names it, or else its emission sequence on its output stream | Into the producer's key that the path is numbered like, once the subscriber records it (`QuerySourceProgress::relayed_paths`, or `relayed_keys` through a bootstrap handover) |

In both cases the view holds a path that has saved nothing yet where the view
stood when the path appeared. For example, a PostgreSQL source feeds a query
directly and through a stateless middleware model: the query keeps the
source's policy key for the direct edge and a `Path` entry for the relay path,
and the source's port view confirms the older of the two. With a policy, the
relay's output edge is routed by the producer's rule
(`position_binding::relay_route`), so it switches, filters repeats and records
skips by the producer's positions, found through the changes' lineage. Edges
from a producer without a policy do not filter repeats; the subscriber's input
progress drops them per path. Source metadata that names another component is
provenance the producer inherited, never its numbering, and a relayed change
without lineage keeps its immediate numbering.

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

Each volatile edge has an on/off **switch** and a **repeat filter**. While an
edge is switched off, the producer skips that subscriber instead of queuing for
it, so a stopped subscriber never blocks its producer. When the edge is
switched on again, the filter drops the changes the edge has already
delivered, by the producer's ordering rule.
[`engine/edge_delivery.rs`](../src/graph/engine/edge_delivery.rs) gives
every Bounded, ByteBounded, Broadcast and Ranked edge both. Durable pipes (QoS,
Retained) and opaque External pipes keep their own read positions and are
neither switched nor filtered.

- The graph switches a subscriber's edges off when it publishes "not ready" at a
  stop request or stop completion, and "unavailable" at a failure. A send that a
  stopped subscriber's full pipe is blocking is abandoned at that moment, so a
  stopped or failed subscriber never holds back its producer or siblings. A
  component's own readiness never switches an edge: that stays backpressure.
- A reconciliation that stops a subscriber only to start it again (a
  `restart`, or a replacement) holds its edges on meanwhile, so nothing its
  producers send is skipped (`Graph::hold_subscribers`). When the
  reconciliation ends, each held subscriber that is not starting or running is
  switched off as its stop would have done.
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
  while its subscriber recovers, the edge records new skips and ignores
  other subscribers' re-reads, which may cover only part of its missing
  range. Once its own re-read is requested, it waits for a position it
  already skipped. The edge's subscriber pins the producer's port view; once it has
  recovered, the view's confirmed position moves back to the older of its
  saved entries and the edges' last deliveries (the only backward move) and
  `reread_generation` increases. The producer re-reads from there, every edge
  drops what it already delivered, and the pin is released when the waiting
  edges received the re-read or the subscriber stops. Several pins take the
  oldest position. A relay path is always caught up this way: its changes are
  the relay's, not the provider's.
- **History gone.** `PositionUnavailable` makes preparation return
  `ResetRequired`, so only that subscriber resets (`autoReset`) or fails
  (`strict`). A re-read that cannot go back far enough reaches the waiting edge
  after its first skipped position, and the start marker fails the subscriber.
- **Replacement.** A recreated subscriber starts with the edges of the one it
  replaced, so it catches up from the replaced instance's saved position the
  same way.

**At bind**, the graph checks that a returning subscriber will be able to catch
up. A subscriber that commits its input progress, on a direct data edge from a
producer with a port view, is decided by what the producer declares:

| The producer declares | The subscriber |
|---|---|
| `rereads` | Is accepted |
| `BootstrapCoordination::catch_up` only | Is accepted when its bootstrap lane reaches a provider paired through that offer, and refused otherwise |
| Neither | Is refused (`Incompatibility::CatchUpUnavailable`, a terminal Binding failure on that subscriber) |

The lane follows `StateLane::resolve`: a subscriber with a seed of its own
(`local_seed`, or a bootstrap provider on its own bootstrap input) or one that
declines initial state on the edge has none. A subscriber whose description
declares volatile progress takes a new snapshot when it returns, so it is never
refused.

Each owner decides replay and retention from what it physically holds,
including snapshots it captured itself. Never combine different owners'
counters into one position by taking their minimum or maximum: the logical
sequence, the transport sequence and reserved numbers mean different things.
Queries, durable middleware and transaction continuous models skip input they
already hold but still record the transport progress they received.

A position policy is not one source per query, a shared query transaction, or
an acknowledgement inferred from queue acceptance. Source-specific history
retention is an additional contract; the policy alone neither retains WAL nor
makes volatile owners durable.

### The graph can own volatile handled-input progress

[`engine/input_progress.rs`](../src/graph/engine/input_progress.rs) owns
the optional `ComponentRecovery::with_volatile_input_progress` publication for
continuous models and Handled reactions that own no atomic progress. It is a
separate field from atomic `committed_progress`, so incompatible owner claims
are rejected rather than overwritten. Accepted reactions, sources, services,
transaction participants and delivery reactions (the Host's delivery runner
keeps an exactly-once input's progress, and the destination's cursor an
at-least-once one's) are not eligible. A continuous model factory that can
also build transaction steps may still use this tracking for the standalone
models it builds; only the steps are excluded.

Publish only after handler success, all output acceptances, continuations and
completion hooks. Batched preflight computes prospective duplicate decisions
without publishing; only completed handling confirms them. Covered replay may
advance transport progress without replacing the handled-input position. Failure or
cancellation fences the owner, and restart requires successful cleanup; an
unclean drop does not release writer ownership.

A clean stop and start of the same instance keeps the volatile handled prefix; a
replacement writer advances the generation and clears it. This is not persistent
replay or an external-effect transaction. Keep the large optional tracking state
boxed and off the default path. The
[normal, batched and interrupted-input tests](../tests/recovery/input_progress.rs)
protect these boundaries.

## Resource ownership and cancellation-safe cleanup

Resources and workers must be released exactly once, in order, even when the
caller is cancelled. This section covers resource dependencies, cancellation
safety, graceful stop and forced cancellation, stopping and shutting down an
instance, and the feedback drain at shutdown.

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

A resource the graph constructs implements `ResourceConstructor`
([`engine/specification.rs`](../src/graph/engine/specification.rs)).
`construct` is required. `construct_with_dependencies` receives only the
declared dependencies, after each was constructed; its default refuses any
("resource constructor does not support dependencies"), so a constructor that
uses its dependencies overrides it rather than ignoring them. Each
construction is bounded by `resource_construction_timeout` (see
[Lifecycle budgets](#lifecycle-budgets)).

### Cancellation must not lose cleanup

Cancellation is the difficult case. Dropping a future does not undo a socket
bind, a blocking write, a nested task or an external effect. Owners must keep
enough state to finish cleanup and to prevent overlapping reuse.

In particular, do not remove a worker's join handle from its owner before an
await that can be cancelled. If the caller disappears at that await, there must
still be an owned handle to join on retry. Use the owned-worker helpers in
[`drasi_contracts::runtime::workers`](../../components/contracts/src/runtime/workers.rs),
which [`drasi_lib::workers`](../src/workers.rs) re-exports: ownership is
acquired before the spawn, and handles are removed only after their completion
is observed. An abort request is not a completed join. Some I/O and draining
workers must not be aborted on timeout at all (`join_owned_worker_gracefully`
keeps them). Plugins reach the same helpers through
`drasi_plugin_sdk::contracts` and register a component's workers with
`spawn_owned_component_worker` or `spawn_owned_scoped_worker`, which keep the
component binding so the workers' logs stay attributed to the component.

The same principle applies to the graph's leases (`GraphLease`, `InstanceLease`), node-task registries,
storage I/O scopes and controller cleanup. A failed cleanup leaves an owned,
retryable obligation, not permission to open a replacement against the same
resources. Dropping a `GraphRun` can mark cleanup as required; only an awaited
asynchronous cleanup can finish it.

### Graceful stop and forced cancellation

Graceful graph or component stop first quiesces the selected producers, upstream
to downstream, and drains the selected edges. Once an input is admitted to a
continuous model or reaction, its call, continuations, forwarding and required
acknowledgement finish before stop hooks run. A stop waits only for
subscribers that are still processing. If a producer's send is blocked on a
subscriber that is not processing, or on the application reaction whose
observer stopped reading (`ObserverDelivery::stalled`), the send is abandoned:
the producer sends that output again when it next starts. A stalled subscriber
in the stop stops at once, and its unhandled input stays unconfirmed for its
next start
([`controller/drain.rs`](../src/graph/engine/controller/drain.rs)). An
application that stops reading its channel therefore does not hold back a stop
or shutdown.
Graph-owned source admission
likewise finishes a submitted journal or registration transaction; quiescence
cancels only the wait for another request, then rejects queued requests without
claiming that they were accepted. A pulled source is the exception: quiescence,
including a graph-change drain, drops its in-flight `next`, because a source
waiting for its next event may never return, and the Host cancels the plugin's
NEXT with it. `Source::next` is therefore cancel-safe by contract: a
source takes an event only in the step that returns it. A NEXT that returned
is never discarded, because a plugin operation completes inside the Host's
poll, which takes its reply. Waits for input or wakeups are cancelled the same
way; an admitted call is not. Pending activations stay in their original
start report until the stop explicitly supersedes them.

A graceful timeout is an explicit failure, not a forced abort or a successful
stop. The in-flight operation stays owned. Eligible paused members are resumed,
every resume failure keeps its component identity, and a later stop can retry
after the work completes. `GraphControl::force_cancel_components` is the explicit
escalation for a selected domain. It requires every registered user of the
shared resource domain, aliases included, and the required propagation
boundaries; unfinished
resource construction or cleanup, or deferred resource metadata, rejects the
request before any cancellation. `ForceCancellationReport` separates interrupted
work from the cleanup joined afterwards. Completed cleanup is not rollback, and an
interrupted generation needs explicit reconstruction with a changed specification
rather than reuse through stop and start.

The forced cancellation validates the complete resource domain before
interrupting anything and joins the processing and control work it reports as
interrupted. A selected member that never started, or is already quiesced, can
still have an idle graph-owned peer-control observer. Force does not report
that observer as interrupted or wait for it to end; it stays owned for later
lifecycle use and is joined when the graph is disposed. Both runtime flavors protect this case in
[`task_execution.rs`](../tests/lifecycle/task_execution.rs).

Successful force cleanup does not repair a damaged generation, and recovery
retirement must still reject it. Reconstruct a fresh owner from the accepted
configuration and recover the producer before changing its output bindings;
construction alone is not recovery.

Cleanup ordering uses the captured **progress-owner dependencies**, not every
data edge or all same-named resources. Stop the producer before retiring the
query and subscriber owners it reads. A failed or timed-out producer stop keeps
those owners and its original typed cause, while unrelated hooks can still run
under a small cleanup budget. Do not launch all stop hooks concurrently, and do
not serialize unrelated cleanup behind one failed branch.

A plugin component's stop follows the same rule at the ABI boundary: the Host
keeps an accepted stop until it completes
([How the Host drives a plugin component](#how-the-host-drives-a-plugin-component)).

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
| `stop()` | Components stopped; the instance can start again | A sweep, not a transaction: it interrupts startup, stops producers before their subscribers (and `QueryConfig` queries after the graph's other components), attempts every component even when one fails and reports all failures together. An incomplete stop is remembered, so calling `stop()` again retries the remaining components instead of reporting "already stopped". A record that a concurrent configuration change replaced or removed is skipped, because that change owns its lifecycle. |
| `shutdown()` | Permanent teardown | Stops components, joins graph-owned tasks, cleans up instance adapters, confirms that cleanup completed and closes the configuration store. It releases the state store handles that queries hold without deleting their data, so another `DrasiLib` in the same process can reopen, for example, the same RocksDB path. Calling it again retries unfinished cleanup. |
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
volatile data durable, and spawned workers and external ingress must use `admit`
or `admit_wait`. See [`feedback.rs`](../src/graph/pipe/feedback.rs) and
[`qos/ingress.rs`](../src/graph/pipe/qos/ingress.rs).

## Live changes and persisted desired state

Every change to an instance goes through its configuration owner, which
persists the desired state before the graph realizes it. The subsections follow
a change in order: a definition is compiled; reconciliation changes the
running topology; acceptance is durable before realization; the change is
recorded in the configuration journal; a running component is updated at a
boundary; components are removed and orphaned data pruned. They end with
isolation groups and process hosting, host-owned components, and what removing
durable state requires.

### A graph definition is compiled into the desired state

A graph definition is one YAML document per instance
(`drasi_contracts::definition::GraphDefinition`, read and written by
[`definition.rs`](../src/definition.rs)). It declares components by role
section (`sources`, `bootstrapProviders`, `continuousModels`, `reactions`
and `services`) with their `kind`, `version`, `config` and `inputs`; the
state stores, secret stores and identity providers they bind
(`stateStores`, `secretStores`, `identityProviders`); `defaults`,
`instance` settings, `parameters` and `isolation` groups. Environment and
parameter references (`${...}`) stay references in the stored state; secrets
are always references.

| Entry point | What it does |
|---|---|
| `DrasiLibBuilder::with_definition`, `with_definition_yaml`, `with_definition_file`, `with_parameters` | Seeds the instance at `build`. With the memory store the definition always seeds it; with a durable store, only when the store holds no configuration for it, and otherwise the whole definition is ignored (`DrasiLib::seed_outcome` reports which). The builder never changes configuration that already exists. |
| `DrasiLib::apply_definition(definition, options)` | `ApplyMode::Replace` makes the definition the whole desired state: additions are created, differences are updated by each factory's plan and omissions are deleted. `ApplyMode::Merge` lists only additions and updates and removes nothing. Entries match current components by `id`, then by name. |
| `DrasiLib::preview_definition` | The change an apply would make, computed the same way and not committed |
| `DrasiLib::export_definition` | The stored state as a definition in normal form: each component by name with its `kind`, `version`, `config` and inputs, every structural field the author wrote (an authored `initialState: true` included) and each setting that differs from its default, references as written, no secret, and IDs only for exact identity or the IDs the author wrote |
| `DrasiLib::make_values_permanent` | Stores the current values of selected environment and parameter references as literals |
| `DrasiLib::create_managed_component`, `remove_component` | Partial edits: a one-entry merge of a definition's component entry, and a deletion |

Each change request is an `AuthoringOperation` that the configuration owner's
driver handles ([`management/runtime.rs`](../src/management/runtime.rs)): a
definition apply or merge, or making values permanent, is
`AuthoringOperation::Definition`, and a preview compiles the same way without
committing; `create_managed_component` adds a component definition
(`Definitions`), and `remove_component` is an `Edit`. `export_definition`
only reads the stored state. For a definition, the driver:

1. compiles the definition against the current state and resolves the
   request's one-time **directives** (`replace`, `restart`, `retire`) from
   names to IDs;
2. refuses the changes the specification forbids (a kind change with `id`, a
   changed application component, a second update of a component whose update
   is incomplete, and others) at their place in the definition;
3. runs the compatibility check over the whole proposed state (the
   configuration check point in
   [When the graph compares them](#when-the-graph-compares-them));
4. commits through `Driver::commit_prepared`.

A merge (`definition::compile_merge`, laid over the current state by
`apply::overlay`) compiles only its entries: names resolve to its entries, then
to the current components, state stores, secret stores and identity providers,
and what it does not mention keeps its stored records.

Refusals are `DrasiError::InvalidConfig` carrying a `DefinitionError` with one
issue per problem, each at its location.

A definition compiles to a `DesiredInstance`: its `topology`
(`DesiredTopology`) holds declarations only, beside the declared state
stores, secret stores and identity providers (`providers`), `defaults`,
`instance` settings, parameters, isolation groups and the configuration-only
facts (`configuration`) that the running graph never receives. In the
topology, a connection whose endpoints are both declared is in
`relationships`; one that names a component not yet declared is kept in
`boundary_relationships`, and a required one binds when its missing endpoint
is declared, without changing either UUID. Both lists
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
not just the `Result`, to learn whether the change was fully applied;
`ReconciliationReport::ensure_committed` returns an uncommitted report whole as a
typed error and does not claim that accepted components are ready.

Disjoint start, stop and drain groups can progress concurrently, and a
conflicting stop may supersede a start. Single-component starts and stops from
`ComponentHandle` that conflict with an in-flight group are queued in
`handle_requests` rather than failed. Each component's requests begin in arrival
order, are revalidated against its current generation, and are dropped if their
caller has gone. A stop that reaches the controller rejects the same component's
queued starts with `StartSuperseded`, so a completed stop is never undone by an
older start. Conflicting group, structural and recovery-freeze commands still
return `OperationInProgress`.

While the controller awaits a reconciliation phase, it keeps serving commands
from the same bounded dispatcher. The reservation refuses structural changes
that conflict with the phase, and lifecycle operations on other components
continue. Resource reservations include each resource's exact aliases and use
weak identities, so they cannot keep retired storage alive. Resource and plugin
notifications are generation-fenced and deferred until reconciliation finishes,
keeping only the latest notification of each kind per registered component.
This prevents an inventory update from invalidating, or being overwritten by,
an owned preflight.

### Durable acceptance precedes realization

Managed configuration persists *what the instance should contain*. Its
configuration store is separate from query indexes, event journals and subscriber
completion state.

**Configuration stores.** Every initialized instance has one; the default is
a private memory store ([`management/memory.rs`](../src/management/memory.rs)),
and [`drasi-config-store-redb`](../../components/config_stores/redb/src/lib.rs)
is the persistent one. A store declares what it provides through
`ConfigurationStore::capabilities()`: a persistent store provides
`configurationPersistence` (and so `stableComponentIds`) and requires
`reconstructible` of every component; the memory store claims nothing.
Implementations must protect credential-bearing records, journals, receipts
and snapshots included, at rest.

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
state store registration (`HostManagementResources::with_versioned_state_store`)
can satisfy pinned recipes; an unversioned registration (`with_state_store`)
cannot. The Server defers resource construction to the graph so missing
dependencies remain owned declarations. Durable source-time merger recipes
require a persistent state store outside any shared storage group, with
persistent checkpoints and cleanup ("time merge requires its own persistent
transaction owner", `SourceTimeMergeModel::new_durable`); shared groups and
volatile memory are not interchangeable profiles.

### The configuration change and its journal

Every accepted request produces one **configuration change**
([`management/change.rs`](../src/management/change.rs); types in
`drasi_contracts::configuration_change`). A desired state is split into
keyed records: the `instance` settings, the `graph` (its ID, `defaults`,
parameter declarations, pipe requirements and isolation groups), one record
per resource ID,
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
`ConfigurationSession::complete_updates` marks it. A `replace` or `restart`
of a component with a planned update is part of its plan (Recreate, or
Restart for an in-place plan); every other `replace` and `restart`, and the
erasure of each component the entry deletes, are the entry's accepted
directives, executed after the commit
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
its current and proposed configuration (see
[Fingerprints and change marks](../../docs/reference/capabilities.md#fingerprints-and-change-marks) and
[`engine/update_plan.rs`](../src/graph/engine/update_plan.rs)):

| Class of change | Plan | The live object may lower it to |
|---|---|---|
| State fingerprint changed, or the fingerprint version | `Recreate` with `Rebootstrap` when the factory rebuilds its state (`supports_state_reconstruction`) and the component gets a starting state (its `bootstrap` setting, else an input that gives one); otherwise `Recreate` with `Reset` | Nothing: the data policy never changes |
| Runtime fingerprint changed only | `Recreate` with `Preserve` | `Restart`, preserving |
| Neither | `Recreate` with `Preserve` | `Restart` or `InPlace`, preserving |

DrasiLib adds the graph facts a plugin cannot see: a change of the resources
bound to the component (its dependencies, stores included) is a state change,
and a change of its input bindings is a state change for a component that
rebuilds state from its inputs (a runtime change for one that binds its
inputs when it is built, and no change otherwise). A kind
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
compute their fingerprints from their schema marks, list the live
boundaries their instances can apply a change at in
`Capabilities::update_modes` (`InPlace`, `Restart`; never `Recreate`, which
is always possible), declare `Capabilities::management` exactly when they
list one, and take live changes through the instance's `PluginManagement`.
The Host reports the listed modes as the kind's `live_update_modes`.

**Which factories rebuild state.**
`ComponentFactory::supports_state_reconstruction` is false unless a factory
overrides it. DrasiLib's `ContinuousQueryFactory` answers for its
`QueryConstructor`, and the Host's `PluginQueryConstructor` for the query
plugin rebuilds. A plugin factory (`PluginComponentFactory`,
[`factory/component_factory.rs`](../../components/host-sdk/src/plugins/factory/component_factory.rs))
rebuilds only for the query plugin, or for a continuous model that declares
`indexed_processing`, `durable_output`, `durable_bootstrap` and
`committed_input_progress`. A state change of every other kind, every plugin
source and reaction, DrasiLib's built-in continuous models and the
application components included, is planned as `Reset`.

**A Reset of a factory that does not rebuild state erases the component's
own state and keeps the graph's.** The replaced object is disposed with
`DisposeReason::Replacement` and `StateIntent::Erase`
(`graph::engine::replaced_state`): its component and processing state, a
delivery reaction's business state and the plugin's external state go. What
the graph keeps for the component stays: its input positions and delivery
progress, its output sequence and incarnation, its source progress, and its
admission journal with the state committed with it. A factory that rebuilds
state carries out a Reset itself, and its replaced object is disposed with
`StateIntent::Preserve`. A Reset needs no reconstruction support from the
factory.

**Rebuilds cascade.** A producer rebuilt from its inputs (a plan that rebuilds
or resets its data, or a recreation or replacement of a component that keeps
its state on a memory store) has every subscriber rebuilt with it, and so on down the graph,
each planned in the same change (`cascade_rebuilds` in
[`runtime/update_planning.rs`](../src/management/runtime/update_planning.rs)).
A subscriber that keeps state rebuilds it from its inputs' starting state, or
empty without one; one that keeps none but takes a starting state from the
producer is recreated and takes a new one; one that takes changes only
follows the rebuilt producer. The cascade crosses isolation boundaries: a
generated bridge reaction that takes a new starting state has its bridge
source in the other instance recreated to serve it.

**A changed resource entry is planned from its fingerprints too.** A state
store, secret store or identity provider has no operation that takes a change
in place, so every accepted change of its entry builds the resource again and
rebuilds its running users over it (`resource_update_plan` and
`stored_configuration` in
[`engine/update_plan.rs`](../src/graph/engine/update_plan.rs); the Host's
`plan_update` and `provider_change` in
[`management.rs`](../../components/host-sdk/src/management.rs)). A `runtime`
change, or a change no fingerprint sees (a `live` setting, another secret
reference), keeps the users' state. A `state` change of a state store means its
data no longer applies, which changes its users' recovery domain: it is
refused unless `retire` allows it. A secret store or identity provider keeps
no data, so every change of one keeps its users' state. Fingerprints see a
reference as written, so a changed value behind an unchanged reference is not
a change of the entry.

The configuration owner commits the current and proposed recipes, the plan and a
stable operation ID as pending intent before any effect
([`management/updates.rs`](../src/management/updates.rs)), and confirms
completion through the configuration store before processing resumes. Unfinished
intent survives a process restart; historical snapshots never replay an update
authorization.

At apply time the graph assesses the change again. If the change needs a
stronger boundary than the accepted plan, `apply` is refused with
`ApplyError::Refused { now_requires, .. }` ("the accepted assessment is
stale").
`ApplyError::Refused` and `ApplyError::Failed` leave the object unchanged.
`ApplyError::Damaged` quarantines it: the graph reports the component as failed
and does not replace it automatically, and its later stop, for example during
removal or shutdown, uses `StopMode::Abort`. An interrupted apply is never
retried on the same object, and applying the same operation ID twice is a
no-op. When a started object applies an update, the graph declares it again
for the proposed configuration, and after a successful apply the instance's
description must equal that declaration (see
[Where declarations come from](#where-declarations-come-from)). A retained object
whose update changes its declared guarantees must therefore report the new
description; otherwise the update fails like a mismatched construction. An
in-place update that a stopped component keeps until its next start, and an
update restored after a process restart, are applied at start without that
comparison. Managed
updates never use an opaque replacement object or a one-off callback.

A definition apply or merge, a partial edit and `update_continuous_model_by_*`
submit changes through this path; use `rename_component_by_id` for a
name-only change. See `apply_component_update` in
[`engine/controller/launch.rs`](../src/graph/engine/controller/launch.rs) and
[`runtime/update_planning.rs`](../src/management/runtime/update_planning.rs).

### Removing a component

`DrasiLib::remove_component(id, ComponentRemoval { .. })`
([`src/management.rs`](../src/management.rs)) removes a source, continuous
model (a query included) or reaction by UUID through the configuration owner
and waits until it has stopped and everything it holds is erased. It returns an
`AcceptanceReceipt`. It does not find bootstrap providers or services; remove
those with a definition apply or merge.

| `ComponentRemoval` field | Meaning |
|---|---|
| `request_id` | Idempotency key. A retry with the same ID and options returns the original receipt, even after the component is gone; a different operation under the same ID conflicts. `None` allocates a fresh ID. |
| `expected_revision` | Reject the removal unless the accepted configuration is at this revision |

A component that others depend on is rejected with "Depended on by: …"
(`remove_requested` in
[`runtime/configuration.rs`](../src/graph/runtime/configuration.rs)), except a
host's own component, which loses that input in the same change.
`can_remove_component_by_id` and `can_remove_component_by_name`
([`ops/graph_ops.rs`](../src/lib_core/ops/graph_ops.rs)) make the same check
without removing anything (`Runtime::removal_dependents`, through the
removal's own rule): `DrasiError::Validation` ("Cannot remove '…': depended on
by: …") when the component has dependents, and `ComponentNotFound` for an
unknown UUID or name. The per-role `remove_source_by_*`,
`remove_reaction_by_*` and `remove_continuous_model_by_*` operations erase the
same way.

**Deleting a component erases its data.** A component's state (settings,
positions, cached and indexed data, and its read positions in the journals it
subscribes to) lives as long as the component.
Every deletion (an apply that omits it, a merge or partial-edit removal,
`remove_component`, `remove_*_by_*`) is a stop, then `dispose` with
`StateIntent::Erase`, never a directive or a flag; restart, recreate and
replace keep state, except a Reset of a factory that does not rebuild state. DrasiLib and the Host erase what they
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
  `pruning_updates` report what it found and did. An instance whose
  configuration store is not persistent and whose builder had no definition
  skips it (`PruningPhase::Skipped`); an isolation child is such an instance,
  and its parent prunes.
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
- Shutdown stops the run and the owner-record task and waits until both have
  ended (`Pruner::halt`), so no pruning or owner-record work touches a store
  after `shutdown()` returns; the next start resumes.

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
is the host that supervises child processes on Unix. The bridge kinds are
DrasiLib's built-in inter-instance bridge, [`drasi-bridge`](../../components/bridge/src/lib.rs),
which a host registers statically (`drasi_bridge::built_in()`); they are
internal infrastructure, not plugins.

### Server and process hosting keep the same instance boundary

Drasi Server hosts the instances its configuration lists, each owning its own
`DrasiLib` and graph. Each instance is one graph definition, written
inline (`definition`) or in a file (`definitionFile`), with its run's
`parameters`, an optional `configurationStore` (`{kind: redb, path, keyFile}`),
the `temporaryDirectory` for its temporary stores and
`predictableComponentIds`. Without a configuration store the definition seeds
the instance at every start; with one, only when the store holds no
configuration, and changes then go through the API. The REST API exports,
applies, merges and previews definitions with the same directives as
`apply_definition` and reads the configuration-change journal
(`/api/v1/instances/{instanceId}/definition`, `/definition/preview`,
`/changes`). Query results reach an
application only through its reactions. An instance's `running` flag is not
every node's readiness, and separate instances do not produce one atomic
inventory or progress snapshot. The
[Server guide](https://github.com/drasi-project/drasi-server/blob/09e177cf9f768e61a2cee143161b4b4934936d46/README.md#instances)
documents those boundaries.

For process separation, the [instance host](../../components/instance-host/README.md)
runs a normal `DrasiLib` in each process, and
the [built-in bridge](../../components/bridge/README.md) (`drasi-bridge`)
carries data between them; an isolation group's child instance and its generated bridge
pairs, in the previous subsection, are the configured form. This is process
hosting, not a special remote node executor. Child-process ownership, bridge
delivery and storage recovery remain distinct. In-process plugins are trusted
code; an ABI panic guard does not isolate aborts or memory faults.

The bridge carries one graph-change format for source, continuous model and query
data, including complete source transactions. Its element-namespace allow-list
must name the exact derived output datasets as well as the permitted physical
source prefixes; query metadata grants no broader authorization.

### Host-owned components

A host can add components, state stores, secret stores and identity
providers of its own for a feature it provides
([`management/hosted.rs`](../src/management/hosted.rs)). A host declared with
`DrasiLibBuilder::with_host_owner` changes them with
`DrasiLib::apply_host_change(HostChange { owner, put, remove })`, one
configuration change recorded with its owner (`ConfigurationChange::owner`)
and stored as `ComponentRecord::owner` and `DesiredProvider::owner`. Their
names begin with the owner's prefix (`<owner>.`), and `put` may not set
`instance`, `defaults`, `parameters` or `isolation`. An author's apply,
merge or preview never matches, adds, updates or removes one, and an export
leaves them out; when an author's change removes or renames a component one
reads, the same change drops or keeps that input (`Driver::rehost`). `apply_desired_state` and snapshot restore are whole-state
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
one. An atomic reset clears the owner's state in one commit
(`HostProcessingContext::reset_state`); a non-atomic one records an
in-progress reset before clearing anything, so an interrupted wipe is never
resumed from partial state. The restarted
sequence numbers are published under a strictly newer output generation, so a
subscriber that deduplicates on identity, generation and sequence cannot mistake
new results for old ones. Recovery compares the stored configuration identity
with the current one, and only a typed recovery error can authorize an
automatic reset: a storage error while reading the stored configuration fails
recovery instead. See the SDK's
[`continuous_model/recovery.rs`](../../components/plugin-sdk/src/continuous_model/recovery.rs),
which the query plugin runs on, and the Host's
[`processing/reset.rs`](../../components/host-sdk/src/plugins/processing/reset.rs).

`autoReset` is a [recovery policy](#chained-persistent-queries) of the receiving query that requires bootstrap.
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

A plugin is a crate built with the plugin SDK (`drasi-plugin-sdk`). It reaches
the graph only through the **plugin ABI** (`drasi-plugin-abi`), a set of
versioned C tables. On the graph side the Host SDK (`drasi-host-sdk`), the
Host, wraps each plugin factory and component in adapters that implement the
graph's own traits, so the graph schedules plugin components exactly as it
schedules in-process ones. Each asynchronous call is an operation handle that
the graph's task polls: graph work never runs on a plugin's I/O runtime, and no
plugin runs a graph executor of its own. The
[plugin interface reference](../../docs/reference/plugin-interface.md) lists
the tables, operation codes, payload limits, Host services, SDK traits and
loading rules; this section explains how they fit together and what must stay
true when you change them. The
[plugin architecture](../../components/plugin-architecture.md) covers the
crates and the loading sequence.

The subsections follow a plugin component from the Host's side: how the Host
drives it, the ABI's version rule and how to extend the ABI, factories and the
services they declare, construction checks, resource plugins, position
policies and progress bindings, input bindings and a reaction's starting state,
output reads, activation credentials, the conformance kits and the plugins in
this repository.

### How the Host drives a plugin component

**Static and dynamic plugins take the same path.** The Host loads a plugin
library (`plugins::load`) or links a plugin definition in process
(`PluginLibrary::from_definition`). Either way it reads the same validated ABI
tables and registers the same factories
([`library.rs`](../../components/host-sdk/src/plugins/library.rs)); only state
stores are linked directly, without the tables. A statically linked test
therefore exercises the loaded path's protocol, but not a separately built
binary.

**Host adapters implement the graph's traits**
([`plugins.rs`](../../components/host-sdk/src/plugins.rs)):

| Adapter | What it is to the graph |
|---|---|
| `PluginComponentFactory` ([`factory/component_factory.rs`](../../components/host-sdk/src/plugins/factory/component_factory.rs)) | A `ComponentFactory` that describes, declares and creates through the plugin's factory and binds the Host services it declares |
| `PluginComponentProxy` ([`proxy/roles.rs`](../../components/host-sdk/src/plugins/proxy/roles.rs), [`proxy/lifecycle.rs`](../../components/host-sdk/src/plugins/proxy/lifecycle.rs)) | One constructed plugin component as a `Component`, and as a `Source`, `ContinuousModel`, `Reaction`, `SnapshotReader` or `Service` |
| `PluginDeliveryReactionProxy` ([`proxy/delivery_reaction.rs`](../../components/host-sdk/src/plugins/proxy/delivery_reaction.rs)) | A delivery reaction, handed one operation at a time: through the Host's `DeliveryRunner` for an exactly-once input, and in order without a Host record for an at-least-once one ([Delivery runners and handlers](#delivery-runners-and-handlers)) |
| `PluginBootstrapFactory`, `PluginBootstrapProxy` ([`bootstrap.rs`](../../components/host-sdk/src/plugins/bootstrap.rs)) | Bootstrap provider factories and providers |
| `ProviderFactoryProxy`, `ProviderProxy` ([`services/providers.rs`](../../components/host-sdk/src/plugins/services/providers.rs)) | Secret store and identity provider factories and providers |
| `PluginRegistry` ([`plugin_registry.rs`](../../components/host-sdk/src/plugin_registry.rs)) | The `PluginSet` that `DrasiLibBuilder::with_plugins` takes: component factories, provider factories, management resources and the query factory |

**Each graph call is one ABI operation.** A proxy method begins one operation
(the `begin` callback of the component's `ComponentVtable`, with an
`operation::*` code and a MessagePack payload), the node task awaits the operation's future, and the proxy decodes
the reply before the graph sees it:

| Graph call | ABI operation |
|---|---|
| The lifecycle hooks | `INITIALIZE`, `START`, `PAUSE`, `RESUME`, `STOP`, `DISPOSE`; an accepted update is `APPLY`, begun through the management table |
| `Source::next` | `NEXT` |
| `ContinuousModel::transform` and its follow-ups | `TRANSFORM`, `CONTINUE`, `ON_WAKEUP`, `DELIVERY_COMPLETED`, `DELIVERY_RESUME`; a transaction step's `TRANSACT` |
| `Reaction::handle` | `HANDLE`, or `HANDLE_BATCH` after batching is negotiated |
| A reaction's starting state | `SNAPSHOT`, then `SNAPSHOT_COMPLETE` for each snapshot input |
| `Service::run` | `RUN` |
| A continuous model's bootstrap input | `BOOTSTRAP_INPUT`, `BOOTSTRAP_COMPLETE`, `BOOTSTRAP_STATUS`, `BOOTSTRAP_RESET`, `BOOTSTRAP_REBUILD` |
| Updated input bindings | `BIND_INPUTS` |

The [ABI guide](../../components/plugin-abi/README.md#lifecycle-and-update-management)
gives every code with its request and reply.

**Data and lifecycle operations on one component are serialized.** A component
runs at most one data or lifecycle operation at a time. `CONTROL`, `WAKE_WAIT`,
`WAKE_PENDING`, `WORKER_FAILURE` and `REREAD_CHECK` use independent shared state
and run beside it
([`plugin-abi/src/lib.rs`](../../components/plugin-abi/src/lib.rs), `operation`).
A plugin's hooks and processing calls therefore never overlap, while its
control, wakeup and worker-failure handlers must use state that is safe to
share.

**A plugin's I/O runs on its own runtime.** Each plugin definition gets one
multi-thread Tokio runtime, built on first use and kept for the life of the
process, whether the plugin is loaded or linked; the SDK enters it only while
the graph polls that plugin's operations
([`io_runtime.rs`](../../components/plugin-sdk/src/io_runtime.rs)). It has one
worker unless `PluginDefinition::with_io_workers` or the
`DRASI_PLUGIN_WORKERS_<ID>` and `DRASI_PLUGIN_WORKERS` variables set another
count, at most 64 (see [Loading](../../docs/reference/plugin-interface.md#loading)).
A plugin's timers, sockets and spawned tasks run there; graph processing never
does.

**The Host checks what crosses.** The proxy decodes every reply against the
registered schemas and checks that an envelope matches its port's direction
and schema (`wire::check_port`). The graph then checks every component's
emissions, in-process ones too, for a declared data output port, an owned
stream and a strictly increasing sequence before forwarding them
(`validate_emissions` in
[`engine/emissions.rs`](../src/graph/engine/emissions.rs)), and a receiving
query validates its input's producer progress before accepting its ordering.
A malformed record, an undeclared output port or an unowned stream fails that
component and generation with a typed error. It is never dropped or turned
into an empty batch, which could falsely advance progress. Independent branches
and the controller stay available: this is a component or protocol failure, not
a graph-driver failure.

**Nothing Rust-specific crosses the C ABI.** Futures, trait objects, `Arc`s,
allocator ownership and runtime internals never do. Producer-owned buffers are
released by their producer. Envelope decoding reconstructs validated owned
objects; a temporary borrow of wire bytes must not outlive its buffer owner.
Libraries stay loaded for the life of the process. These are trusted
in-process plugins, not sandboxed workers or hot-unloadable code.

**Host services are revocable.** Optional transaction, source admission,
bootstrap, progress and delivery services are mediated by Host-owned, revocable
handles. For example, a transactional plugin step sends storage requests
through a mailbox that the Host serves inside the borrowed transaction. The Host
never extends a borrowed Rust context to an invented static lifetime, and a
late callback after cancellation fails rather than reaching a replacement's
storage.

**A stop is kept until it completes.** `PluginComponentProxy` keeps an accepted
`STOP` operation across cancelled and timed-out waits and fences new component
and control work; a retry polls that operation rather than starting another
stop. The component's output-snapshot and credential service bindings stay
active while accepted SQL or HTTP work drains, and are deactivated only after
the stop completes. A `CLOSED` failure, or a nonempty reply to an operation
that returns nothing, is an error, not proof of drain. A bootstrap
coordinator's cleanup follows the same rule for its own bindings.

For scheduling and lifetime changes, start with the
[plugin SDK design](../../components/plugin-sdk/README.md), then
[`proxy.rs`](../../components/host-sdk/src/plugins/proxy.rs) and
[`factory.rs`](../../components/host-sdk/src/plugins/factory.rs). For service
changes, follow
[`transaction.rs`](../../components/host-sdk/src/plugins/proxy/transaction.rs),
[`admission.rs`](../../components/host-sdk/src/plugins/services/admission.rs),
[`bootstrap.rs`](../../components/host-sdk/src/plugins/bootstrap.rs) or
[`delivery_reaction.rs`](../../components/host-sdk/src/plugins/proxy/delivery_reaction.rs).
Keep the [plugin ABI](../../components/plugin-abi/src/lib.rs) separate from
the graph's in-process types.

### Plugin ABI versions and load-time checks

The ABI is versioned on its own, independently of crate versions; the
reference lists the [constants](../../docs/reference/plugin-interface.md#versions).
Before 1.0 every minor version is breaking, so the Host accepts only its own
major and minor (`accepts_abi_version`). From 1.0 it will accept the same major
with an older or equal minor, and tables will grow only by appending fields.
Every table starts with a `Header` (magic, major, minor and size). The Host
validates the header, and that the size matches the accepted minor's layout,
before it reads the rest of the table or makes any callback, so in practice
hosts and plugin libraries are built from the same revision until 1.0.

`export_plugin!` embeds the marker `drasi-plugin-abi=<ABI_VERSION>` in every
library, so build, publication and registry tools can identify a binary's ABI
without loading it. Plugin crates also declare `[package.metadata.drasi-plugin]`
with an explicit `abi-version`; tools never infer an ABI from a package
version.

Optional interfaces cross the ABI as **extension tables**, listed once in
`drasi_plugin_abi::extensions!`; the SDK generates its exports and the Host its
symbol checks from that one list (see
[Exported symbols](../../docs/reference/plugin-interface.md#exported-symbols)).
A library exports every table, and the Host refuses a library that lacks one.
A capability a factory declares whose callbacks the table lacks is refused, and
an unsupported capability is never treated as an empty result.
`position_policy` needs no declaration: the Host asks every component.

### Adding an ABI extension, an operation code or a Host service

A change that crosses the plugin boundary touches every layer. Check each
place:

1. **The ABI** (`drasi-plugin-abi`): the new table type with its `Header` and
   its entry in `extensions!`, or the new code in `operation`. Before 1.0 any
   layout change, a new table or field included, needs every plugin library
   rebuilt; the header check refuses the old ones
   ([version rule](../../components/plugin-abi/src/lib.rs)).
2. **The plugin SDK**: the export (`export/`) and, for something a factory opts
   into, its `Capabilities` or `HostServices` flag, the validation that refuses
   the flag without its implementation (`FactoryMetadata::validate`,
   `PluginDefinition::new`) and, when the constructed object must match it, a
   check in [`export/instance.rs`](../../components/plugin-sdk/src/export/instance.rs).
   A component hook that a capability enables is a typed handler the
   component returns, never a defaulted trait method: the export dispatches
   the new operation only through the handler, and construction refuses a
   handler that disagrees with the flag
   ([What the SDK checks at construction](#what-the-sdk-checks-at-construction)).
   A service that binds a resource also needs its slot in
   `FactoryMetadata::slots`.
3. **The Host SDK**: the table check in
   [`library.rs`](../../components/host-sdk/src/plugins/library.rs)
   (`read_extension`), the proxy method or service binding under `proxy/` or
   `services/`, and the binding of the service's slot in
   [`factory/component_factory.rs`](../../components/host-sdk/src/plugins/factory/component_factory.rs).
4. **Tests**: the role's conformance kit
   ([`testing.rs`](../../components/plugin-sdk/src/testing.rs)) when every
   plugin of a role must pass the new behavior, with a test double in
   [`testing/host.rs`](../../components/plugin-sdk/src/testing/host.rs)
   (`TestHost::bind`) for a new service the kits should bind, the Host SDK's
   plugin tests
   ([`plugins/tests/`](../../components/host-sdk/src/plugins/tests.rs)), and a
   run against separately built libraries (`make build-test-plugins`).
5. **Documentation**: the
   [plugin interface reference](../../docs/reference/plugin-interface.md), the
   [ABI guide](../../components/plugin-abi/README.md) and the
   [plugin SDK guide](../../components/plugin-sdk/README.md).

### Factories, descriptions and Host services

A plugin library implements the SDK's `Factory` trait
([`definition.rs`](../../components/plugin-sdk/src/definition.rs)) for each
component kind it exports: `metadata()`, `configuration()`, `declare(..)` and
`create(..)` are required, and the factory-level implementations
(`activation_credentials()`, `bootstrap_coordination()`,
`owned_state_inventory()`) exist exactly when their capability is declared. The
reference lists every trait of every role with its defaults
([SDK traits by role](../../docs/reference/plugin-interface.md#sdk-traits-by-role)).
What matters on the graph side:

- `declare` is the pure instance declaration
  ([Component descriptions](#component-descriptions-and-connection-checks)); the
  Host forwards it and adds only what it owns.
- `create(&CreateRequest, ControlSender, ServiceBindings)` is the single
  configuration-only constructor. It must carry an accepted `update_directive`
  into the new object or reject it. I/O belongs in lifecycle and processing.
- A source whose bootstrap coordinator is bound is constructed by that
  coordinator (`PluginSourceBootstrapCoordinator::create_source`), not by
  `create`; it receives the same `ServiceBindings`, whose source progress is
  the binding its live view reads.
- `PluginComponent::configuration` is required; the Host validates it against
  the factory schema at construction and uses it for update planning and
  reconstruction.

**Bootstrap factories come in two kinds**
([`bootstrap.rs`](../../components/plugin-sdk/src/bootstrap.rs)). An unpaired
`BootstrapFactory` (`metadata`, `describe`, `create`) builds its providers from
their own configuration. A `PairedBootstrapFactory` is a concrete type
(`metadata`, `describe`, `create_with_source_bootstrap`) whose providers the
served source's coordinator opens. A definition takes them as
`BootstrapFactoryEntry` variants (`Unpaired`, `Paired`; `new_with_bootstrap`
and `with_bootstrap_factories` accept anything that converts into one), refuses
an unpaired factory that declares a pairing, and the export dispatches each
entry by its variant, so neither kind can be asked to construct a provider the
other way. A bootstrap provider has no subscriber-scope hook of its own: the
SDK checks a paired provider's subscriber once, when the coordinator opens it
(see [Paired bootstrap](#paired-bootstrap-borrows-the-sources-engine)). The
Host's `PluginBootstrapProxy` keeps the subscriber it created an unpaired
provider for, and the graph's own
`SubscriberBootstrapProvider::validate_subscriber_scope` checks it when it
binds the provider
([`bootstrap.rs`](../../components/host-sdk/src/plugins/bootstrap.rs)).

`Capabilities::services` (`HostServices` in
[`metadata.rs`](../../components/plugin-sdk/src/metadata.rs)) is the one
declaration of the Host services a factory's components are constructed with.
The Host binds any subset of the declared services and passes them together to
`create` as `ServiceBindings`; the Host-owned delivery and indexed processing
(`Capabilities::indexed_processing`) are always bound when declared. The
reference gives each service's binding, roles and limits
([Host services](../../docs/reference/plugin-interface.md#host-services)).
Contradictory combinations name two owners of the same fact and are refused
(`HostServices::validate` in
[`metadata.rs`](../../components/plugin-sdk/src/metadata.rs)):
`source_admission` with `source_progress`, `delivery_reaction` with
`reaction_batching`, and `bootstrap_coordination` with `component_state`. A
coordinated source may declare on-demand `credentials`: its coordinator
receives them with the other bound services. `bootstrap_coordination` is
also refused except on a source that declares `source_progress`, and
`source_admission` except on a source with a single output; the reference
lists every service's roles.
Each service is implemented on the Host side under
`components/host-sdk/src/plugins/`:

| Service | Host module |
|---|---|
| `source_progress` | [`services/progress.rs`](../../components/host-sdk/src/plugins/services/progress.rs) |
| `source_admission` | [`services/admission.rs`](../../components/host-sdk/src/plugins/services/admission.rs) |
| `output_snapshot_reads` | [`output/snapshots.rs`](../../components/host-sdk/src/plugins/output/snapshots.rs) |
| `delivery_reaction` | [`proxy/delivery_reaction.rs`](../../components/host-sdk/src/plugins/proxy/delivery_reaction.rs) |
| `reaction_batching` | [`proxy/roles.rs`](../../components/host-sdk/src/plugins/proxy/roles.rs) (`handle_batch`) |
| `bootstrap_coordination` | [`bootstrap/coordination.rs`](../../components/host-sdk/src/plugins/bootstrap/coordination.rs) |
| `activation_credentials`, `credentials` | [`services/identity.rs`](../../components/host-sdk/src/plugins/services/identity.rs) |
| `component_state` | [`services/component_state.rs`](../../components/host-sdk/src/plugins/services/component_state.rs) |
| `Capabilities::indexed_processing` | [`processing/`](../../components/host-sdk/src/plugins/processing.rs) |

`PluginDefinition::new` (and `new_with_bootstrap` for libraries that also export
bootstrap factories, `new_with_providers` for provider-only libraries) checks
the library when it is defined, so a broken plugin is refused at load rather
than at first construction. It refuses a library with no factories,
conflicting plugin provenance, invalid metadata or service combinations, a
factory-level implementation (credential endpoint, bootstrap coordinator or
owned-state inventory) that is present without being declared or declared
without being present, an owned-state inventory without
`erases_owned_state`, a published configuration that differs from the
factory's `configuration()`, a configuration field without a description or a
key that is not camelCase (for every component, bootstrap and provider
factory), bootstrap `details` that do not match the bootstrap schema, an
unpaired bootstrap factory that declares a pairing, duplicate bootstrap or
provider factories, and a provider factory whose declared role differs from
the role it implements. A bootstrap factory's `details` are published with its
metadata, as every other factory's are, and reach the graph definition's
schema through the bootstrap node's `configuration_json_schema`
([`bootstrap/node.rs`](../../components/host-sdk/src/plugins/bootstrap/node.rs)),
so each setting's description is shown. The developer guide covers
the author's side in
[Implement the factory](developer-guide/README.md#implement-the-factory) and
[Declare Host services](developer-guide/README.md#declare-host-services).

### What the SDK checks at construction

`create` returns a `CreatedComponent`: the component as one `Component` variant,
which selects its role (source, continuous model, transaction step, reaction,
delivery reaction, transactional delivery reaction or service), and an
optional control handler. Before the Host sees the object, the SDK checks it
against the factory's metadata
([`export/instance.rs`](../../components/plugin-sdk/src/export/instance.rs)):
its descriptor against the declared ports, its role, a reaction's completion,
snapshot handlers and batching policy, the delivery-reaction mode, the
transactional interface and its schemas, and that each optional handler
(control, management, input bindings, bootstrap input, durable output, wakeups,
continuations, batching) exists exactly when its capability is declared. A
source with a recovery reader but no negotiated progress service is refused.
Most plugin defects surface here, at the first construction, rather than at
load.

**Capability hooks are typed handlers.** A component exposes each optional
capability as a handler object that its accessor returns, present exactly when
the factory declares the capability and fixed for the object's lifetime
([`component.rs`](../../components/plugin-sdk/src/component.rs)):

| Capability | Accessor | Handler and its methods |
|---|---|---|
| `Capabilities::continuations` | `PluginContinuousModel::continuations()` | `PluginContinuations`: `has_pending_emissions`, `continue_transform` |
| `Capabilities::wakeups` | `PluginContinuousModel::wakeups()` | `PluginWakeups`: `wakeup_source`, `on_wakeup` |
| `HostServices::reaction_batching` | `PluginReaction::batching()` | `PluginReactionBatching`: `policy`, `handle_batch` |
| `Capabilities::management`, for the logic of a stateful continuous model | `ContinuousModelLogic::updates()` | `continuous_model::ContinuousModelUpdates`: `plan_update`, `apply_update` |

Construction refuses a handler that disagrees with the declaration in either
direction ("… handler does not match its declared capability"). The export
([`export/instance.rs`](../../components/plugin-sdk/src/export/instance.rs),
[`payload.rs`](../../components/plugin-sdk/src/export/payload.rs),
[`plugin.rs`](../../components/plugin-sdk/src/export/plugin.rs)) dispatches
`CONTINUE`, `ON_WAKEUP`, `HANDLE_BATCH` and the batching policy only through
these handlers, so a hook without its capability cannot be reached. A
component-level handler belongs to the object, so construction is the earliest
point it can be checked; factory-level handlers (activation credentials,
bootstrap coordination, owned-state inventory) are checked when the plugin is
defined. Two hooks keep a default because it is the right answer:
`PluginContinuousModel::delivery_completed` does nothing for a model without
durable output, which retains nothing to trim, and
`PluginDurableBootstrapInput::begin_rebuild` returns `false`, so the Host
resets the model and reads a fresh snapshot.

### Resource plugins

Besides component and bootstrap factories, a library can publish factories for
the three resource roles, state stores, secret stores and identity providers
(`PluginDefinition::with_providers`, or `new_with_providers` for a library that
publishes nothing else;
[`providers.rs`](../../components/plugin-sdk/src/providers.rs)). A
`ProviderFactoryMetadata` names the kind and its version, its `role` (a
`ResourceRole`), its protocol and configuration versions, a described
configuration schema, its kind lists, its fingerprint version and, for a secret
store or identity provider, its request concurrency
([`metadata.rs`](../../components/plugin-sdk/src/metadata.rs)).
`ProviderFactoryMetadata::new` declares the role's kind lists, and `validate`
refuses lists whose `provides` differ from the role's: exactly `secrets`
(`KindCapabilities::secret_store`), `identity` (`identity_provider`) or the two
storage services (`state_store`). `max_concurrency` is an `Option` set with
`with_max_concurrency` (1 to 64, 16 by default); a state store declares none
and is refused if it does. A state store factory states the durability of one
configuration (`StateStoreFactory::durability`, required and pure), and what
the store provides follows from it: `declare`, an inherent method of
`dyn StateStoreFactory` that a store cannot override, returns
`state_store_claims` (the two storage services, and `persistence` for a
durability that survives a process restart).

Secret stores and identity providers load from a library's `providers`
extension table. State stores are linked in process only: exporting a library
that publishes one is refused ("state stores are static-only; register the
plugin in process"). The Host's `ProviderProxy` bounds each provider's
concurrent requests and gives each operation a deadline (the numbers are in
[Service and provider limits](../../docs/reference/plugin-interface.md#service-and-provider-limits)),
and logs provider messages only at debug level on target `drasi::providers`
([`services/providers.rs`](../../components/host-sdk/src/plugins/services/providers.rs)).
The SDK refuses a provider `REQUEST` until `OPEN` has succeeded (`PROTOCOL`,
[`export/providers.rs`](../../components/plugin-sdk/src/export/providers.rs)).
A provider's refusal of its configuration crosses the ABI as a typed
`ConfigurationRefusal` (`transport::Failure::refusal`, built by
`Failure::refused` or from the plugin's error), which stays in the Host's error
chain with the refused setting. The Host passes every kind's `validate` to
DrasiLib (`ProviderDescriptor::validate` in
[`definition/registry.rs`](../src/definition/registry.rs)), and a state
store's `declare` (`ProviderDescriptor::declare`). DrasiLib asks them when it
checks a configuration and reports a refusal at
`<section>.<name>.config.<field>`, tagged `[R7]`; an error that names no
setting is reported at the entry's `kind` as a defective declaration
([`compatibility.rs`](../src/definition/compatibility.rs)).
The [Host SDK guide](../../components/host-sdk/README.md#resource-plugins-secret-stores-identity-providers-and-state-stores)
has the registry and the resource entries.

### Position policies

The `position_policy` extension exposes a producer's retained position
comparator. Factory metadata declares nothing for it: at construction the
Host asks each instance whether it has a comparator, reads the one it has and
attaches the policy with `ComponentRecovery::with_subscriber_positions`.

The source returns one stable, immutable position-policy handle. Comparisons
can run outside the component's mutable-operation lock, including while an I/O
operation is pending. Both arguments use the source's checkpointable position
format, bounded to 65,536 bytes. Keep comparator errors; a comparator panic
quarantines the instance and wakes waiters. Queued input can keep the
comparator after the component is removed, so the producer-owned handle and the
loaded library must outlive every such use. The Host's comparator handling
lives in
[`input_position.rs`](../../components/host-sdk/src/plugins/services/input_position.rs);
data-only contracts are in
[`drasi-contracts`](../../components/contracts/src/graph/input_position.rs).

### Progress bindings

Who records how far a component has processed its inputs depends on the
component:

| Component | Progress binding |
|---|---|
| Plugin source | Its own port view, which the Host creates; an optional `source_progress` binding names the state store (`QueryStateStoreResource`) that keeps it |
| `QueryConfig` query, DrasiLib's own continuous models | A `sourceProgress` resource entry bound under `source_progress` |
| Plugin continuous model without committed input progress, Handled reaction that is not a delivery reaction | `input_progress`: graph-owned, volatile handled-input progress |
| Delivery reaction | For an exactly-once input, the Host's `DeliveryRunner` ledger in its `delivery` binding, and, over a lossless in-memory pipe from a replaying continuous model, the producer's unconfirmed output, which it confirms only once the reaction has handled it; for an at-least-once input, no Host record: the destination's cursor ([Delivery runners and handlers](#delivery-runners-and-handlers)) |
| A definition's query, and any other plugin continuous model on the SDK runtime | Its committed input progress, which its `processing` resource publishes (`Capabilities::committed_input_progress`); for a `QueryConfig` query the same publication goes into its `sourceProgress` entry |

A `sourceProgress` resource entry names the component whose input positions it
saves (`component`) and that component's state store resource (`stateStore`),
which is the entry's only dependency, of purpose `StateStore`. The progress
resource takes that store's claims, so the store decides its durability. When
the Host's processing service binds a component's progress to its transaction,
it refuses progress whose durability differs from the state store's: volatile
progress cannot adopt persistent checkpoints, and committed progress requires
them (`CommittedProgressPublication::bind_owner`, reached from
[`processing/progress.rs`](../../components/host-sdk/src/plugins/processing/progress.rs)).

For `input_progress`, the Host attaches the volatile contract, but the handle
never enters the plugin and direct proxy calls never publish it. An instance
with volatile input tracking cannot become a transaction participant. The
[Host SDK guide](../../components/host-sdk/README.md#handled-input-progress-and-position-policy)
gives the plugin author's side.

### Input bindings and component-owned resources

A reaction or continuous model opts into `Capabilities::binds_inputs` when it
needs producer identity. The Host supplies `CreateRequest::inputs` from the
declared edges: input port, output component and port, and stream. It holds
construction until the streams are bound and reconstructs the component when
relevant bindings change. `Capabilities::input_binding_updates` instead delivers
the current bindings before start and processing, without reconstruction. The
plugin must not infer identity from a stream's spelling, a record namespace or
an inherited annotation. Multi-output producers use explicit aliases through
the shared `OutputAliases` and `ReactionOutputs` helpers
([`graph_view.rs`](../../components/contracts/src/data/graph_view.rs)).

This is how the HTTP, gRPC, SSE, log and stored-procedure reactions, and the
built-in bridge reaction, receive graph changes from sources and continuous
models (queries included) without treating them all as query results. The application reaction hands its inputs to the program
through a channel or a callback; it reads any producer output whose schema
it names, and binds its inputs only for a snapshot input.

**A reaction's starting state.** A snapshot input is an optional per-input
capability: an input whose handler replaces state takes its producers' current
contents at each start, before any change. Each snapshot input has a bootstrap
input, which the graph connects to its producers' current contents as it does
a continuous model's bootstrap (the reaction row of the
[bootstrap ports table](#bootstrap-travels-over-bootstrap-ports)), and hands
to the reaction through `bind_bootstrap` (`BootstrapPorts`). Who reads it
depends on where the reaction runs:

- **A plugin reaction**: the Host's proxy reads it. The plugin returns a
  `SnapshotReader` from `PluginReaction::snapshot_reader(port)` only for an
  input whose handler replaces state; its presence is fixed at construction
  and involves no I/O. `Capabilities::snapshot_inputs` must list exactly the
  ports that return a handler; the SDK checks this when it constructs the
  reaction and refuses a snapshot sent to any other port. At each start, once
  the plugin has started (`START`) and before any change, the proxy reads
  those contents and passes each producer's snapshot envelopes to
  `replace_snapshot` (`SNAPSHOT`); it then ends each snapshot input's starting
  state with `complete_starting_state` (`SNAPSHOT_COMPLETE`), also when the
  producers gave none, and skips the changes the read already covered
  ([`proxy/starting_state.rs`](../../components/host-sdk/src/plugins/proxy/starting_state.rs),
  [`snapshot_reader.rs`](../../components/contracts/src/bootstrap/snapshot_reader.rs)).
- **An in-process reaction** reads its bootstrap input itself, in its own
  `start`. The application reaction built with `application::snapshot_input`
  hands the program one envelope per input stream on its `bootstrap` port,
  holding the stream's whole current contents, before the changes that follow
  on `in`
  ([`application/reaction/starting_state.rs`](../src/application/reaction/starting_state.rs)).

The graph never calls `Reaction::snapshot_reader` (declared in
[`component/contract.rs`](../src/graph/component/contract.rs)). The Host's
proxy answers it for the ports `snapshot_inputs` lists, but both paths above
read the starting state without it. Snapshot inputs work with multi-port reactions, custom schemas and several
producers on one input.

Plugin-private clients, sockets and workers stay owned by the component.
Declared storage, progress, bootstrap and identity services keep the graph's
explicit ownership, borrowing and dependency rules. Plugins spawn and join their
owned I/O workers with the helpers described in
[Cancellation must not lose cleanup](#cancellation-must-not-lose-cleanup),
reached as `drasi_plugin_sdk::contracts::runtime::workers`, or through the
SDK's `ActivationScope`, which spawns with the same helper
([Pausing waits for every worker to reach a boundary](#pausing-waits-for-every-worker-to-reach-a-boundary)); a plugin should
not depend on the query runtime for that.

### Output read services

The `output_reads` and `output_follow` extensions expose each output's
registered providers independently of pending `next` or `transform` work.
Factory metadata (`output_snapshots`, `output_projections`, `output_replays`,
`output_follows`, `output_queries`) must match the registrations captured,
without I/O, at construction. An unsupported extension is not an empty read
result.

Reads are served only while the component is started. The Host opens an owned
transfer, captures one provider observation and pulls bounded pages until the
advertised record or envelope count is complete, so a complete snapshot, replay
or query view has no transport-wide size cap. A record or envelope too large
for one page is an explicit `OutputReadLimit` error, never truncation, and a
component's in-flight reads, transfers and follow leases are bounded, with
excess requests reported busy; the
[SDK guide](../../components/plugin-sdk/README.md#optional-per-output-snapshot-replay-follow-and-query-readers)
gives the numbers. Stop, restart, replacement and release fence every read,
close every follow lease synchronously and release captured transfer state. A
follow item stays owned until the Host acknowledges it, so cancelling a
completed but unobserved reply cannot lose it. These are bounded volatile
handovers, not durable subscribers.

A separate, read-only **output-snapshot service**
(`HostServices::output_snapshot_reads`) lets an opted-in reaction or continuous
model read an allowed set of outputs through `HostOutputSnapshots`.
`PluginOutputSnapshotsResource` supplies the Host's endpoint allow-list and
limits, and construction binds it to the output catalogue. The service streams
validated full records from one captured snapshot, one bounded operation at a
time. It grants neither graph ownership nor writes, and it does not establish an
atomic snapshot-plus-live follow. The SSE reaction uses it. Do not confuse it
with exporting a component's own providers or with accepting incoming recovery
snapshots.

See also the [in-process reader model](#reading-state-without-running-another-query).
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

`identity` recipes name an identity provider instance or a provider factory
the graph constructs ([resource plugins](../../components/host-sdk/README.md#resource-plugins-secret-stores-identity-providers-and-state-stores)).
An error never falls through to another provider or to literals. Without the
binding, the component uses the literal credentials in its configuration. Credentials are acquired again for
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

A coordinated source and its coordinator require the same identity resource. This
does not add bootstrap authentication to a connector by itself. See the
[SDK contract](../../components/plugin-sdk/src/providers/activation_credentials.rs),
[Host resolution](../../components/host-sdk/src/plugins/services/identity.rs)
and [shared recipe](../../components/host-sdk/src/management/providers.rs). Prove
rotation against a real database by changing its password or token source on the
same stopped and restarted component, not by constructing a new object.

A trait implemented by an in-process Rust component does not automatically exist
across FFI. Test separately built libraries and real capability negotiation, not
only Rust mocks in one binary.

<a id="test-plugins-with-the-conformance-kit"></a>

### Test plugins with the conformance kits

The SDK's `testing` module (feature `test-support`, never enabled by plugin
libraries) has a conformance kit for every role
([`testing.rs`](../../components/plugin-sdk/src/testing.rs)). Each role's
standard lists its kit's scenarios in its Tests section, and the plugin
interface reference covers what the kits share
([Test a plugin](../../docs/reference/plugin-interface.md#test-a-plugin)):

| Role | Kit |
|---|---|
| [Source](../../components/sources/STANDARD.md#tests) | `SourceConformance`, with a `SourceProbe` that offers one event from outside |
| [Reaction](../../components/reactions/STANDARD.md#tests) | `ReactionConformance`, with a `ReactionProbe` that builds inputs and observes the destination |
| [Continuous model](../../components/continuous-models/STANDARD.md#tests) | `ContinuousModelConformance`, with a `ModelProbe`; `TestTransaction` for a transactional model |
| [Service](../../components/services/STANDARD.md#tests) | `ServiceConformance` |
| [Bootstrap provider](../../components/bootstrap-providers/STANDARD.md#tests) | `BootstrapConformance` (standalone) and `PairedBootstrapConformance` (paired, with its source's factory) |
| [State store](../../components/state-stores/STANDARD.md#tests) | `StateStoreConformance` (feature `state-stores`) |
| [Secret store](../../components/secret_stores/STANDARD.md#tests), [identity provider](../../components/identity-providers/STANDARD.md#tests) | `secret_store_conformance`, `identity_conformance` ([`testing/providers.rs`](../../components/plugin-sdk/src/testing/providers.rs)) |

The component kits construct through the factory as a Host does: in the graph
scope `testing::host::scope()`, through the source's bootstrap coordinator when
it declares coordination, and with exactly the Host services the factory
declares bound to test doubles (`TestHost`,
[`testing/host.rs`](../../components/plugin-sdk/src/testing/host.rs)). Each
double serves the service's own ABI table, so the component reads source
progress, admission, component state and credentials through the real
`HostSourceProgress`, `HostAdmission`, `ComponentStateService` and
`CredentialService`. `TestHost::without(OptionalService::..)` leaves unbound a
service that a definition may omit although the factory declares it. At every
construction a kit checks that the component's handlers match its declaration
([What the SDK checks at construction](#what-the-sdk-checks-at-construction))
and that its `configuration()` passes the schema.

The dispose matrix (`DISPOSE_MATRIX`) has six entries: every `DisposeReason`
with `StateIntent::Preserve`, `Removal` with `Erase`, and `Replacement` with
`Erase`, the disposal of a Reset of a factory that does not rebuild state
([Live updates](#live-updates-assess-then-apply-at-a-boundary)), which every
plugin source and reaction meets on a state change.

`SourceConformance::new` and `ReactionConformance::new` wrap a linked
`Factory`. The Host SDK's `plugins::conformance::LoadedTarget::load(path, kind)`
(the library's factory of that kind, such as `drasi.source/http`; Host SDK
feature `test-support`) supplies a target that drives a built dynamic library
through the exported C ABI, using the same proxy as a host's graph, so the
source and reaction scenarios cover the loaded path too. A loaded run binds no
Host service: the target keeps the defaults of `ConformanceTarget`'s
`create_bound_source` and `create_bound_reaction`. Declared services are
therefore exercised only on the linked path, and live update application
(`apply`) needs the linked factory. See
[`conformance.rs`](../../components/host-sdk/src/plugins/conformance.rs) and
[Test a plugin with the conformance kit](developer-guide/README.md#test-a-plugin-with-the-conformance-kit).

Two kinds of component are only partly covered:

- **Delivery reactions.** `ReactionConformance` builds only a plain reaction
  and refuses any other ("factory did not create a plain reaction; a delivery
  reaction runs through the Host's delivery runner"), so neither an external
  nor a transactional delivery reaction runs its lifecycle scenarios. Test one
  with `ReactionConformance::change_matrix`, which only declares, the
  declaration checks and the Host SDK's
  [delivery reaction tests](../../components/host-sdk/src/plugins/tests/delivery_reaction.rs),
  which drive its lifecycle and deliveries through the Host.
- **Stateful continuous models.** Their lifecycle, recovery and output belong
  to the SDK's stateful runtime over the Host's indexed processing, which the
  kit does not imitate: it refuses to construct such a model and checks its
  factory with `ContinuousModelConformance::stateful_declaration`. The Host
  SDK's suites drive the runtime, such as the
  [processing tests](../../components/host-sdk/src/plugins/tests/processing.rs)
  and the [query plugin suite](../../components/host-sdk/tests/query_plugin).

The table-driven declaration checks (`KindDeclarations`,
`bootstrap_fingerprints` and `assert_bootstrap_changes` in
[`testing/declaration.rs`](../../components/plugin-sdk/src/testing/declaration.rs))
serve any factory.

<a id="current-source-adoption-and-subscriber-boundaries"></a>

### Plugins in this repository

The [plugin catalogue](../../docs/reference/plugins.md) lists every plugin
and kind, [components/PLUGINS.md](../../components/PLUGINS.md) says how to
build and load one, and each plugin's `README.md` and `CONFIGURATION.md`, and
for a source, reaction or service its `DESIGN.md`, own its detailed behavior:

| Role | Plugins |
|---|---|
| Sources | HTTP, gRPC, OpenTelemetry, PostgreSQL, MySQL, SQL Server, SQLite, counter, mock |
| Bootstrap providers | HTTP, PostgreSQL, MySQL, SQL Server, SQLite, mock |
| Continuous models | Continuous Query, Continuous Middleware (stateless and stateful), Continuous View, Continuous Arithmetic, Continuous Policy, Continuous Optimizer, Continuous Geometry |
| Reactions | HTTP, gRPC, SSE, log, capture, profiler, and stored-procedure reactions for PostgreSQL, MySQL and SQL Server |
| State stores | RocksDB and Garnet, linked statically only; `drasi.state-store/memory` is built in |
| Secret stores | file |
| Identity providers | the test identity provider (`drasi.identity-provider/test`) |
| Services | None |
| Test components | `drasi-test-components` ([`components/testing/`](../../components/testing/src/lib.rs)): deterministic sources, bootstrap providers, continuous models and reactions, in no production registry |

Every plugin meets its role's standard:
[sources](../../components/sources/STANDARD.md),
[bootstrap providers](../../components/bootstrap-providers/STANDARD.md),
[continuous models](../../components/continuous-models/STANDARD.md),
[reactions](../../components/reactions/STANDARD.md),
[services](../../components/services/STANDARD.md),
[secret stores](../../components/secret_stores/STANDARD.md),
[identity providers](../../components/identity-providers/STANDARD.md) and
[state stores](../../components/state-stores/STANDARD.md). A component plugin
crate follows one layout: `lib.rs` (kind constants, factory, `plugin()` and the
export), `config.rs` (its configuration and published definition), and
`component.rs`, or `snapshot.rs` for a bootstrap provider. Its component type
is named `<Name><Role>` and its configuration type `<Name><Role>Config`
(`CounterSource` and `CounterSourceConfig`, `CaptureReaction` and
`CaptureReactionConfig`); a continuous model's are `Continuous<Name>`,
`<Name>Logic` and `<Name>Config` (`ContinuousPolicy`, `ViewLogic`,
`PolicyConfig`). See [`components/AGENTS.md`](../../components/AGENTS.md).
The resource standards give their own layouts: a secret store keeps its store
in `store.rs`, an identity provider its provider in `provider.rs`, and a state
store its parts in `provider.rs`, `provider/factory.rs`, `provider/config.rs`,
`provider/session.rs` and `owners.rs`.

A few boundaries matter to `drasi-lib` maintainers:

- The PostgreSQL, MySQL and SQLite sources expose separate factories for row
  and whole-transaction output, for example `drasi.source/postgres-changes`
  and `drasi.source/postgres-transactions`; the SQL Server source has row
  output only (`drasi.source/mssql-changes`). Row and whole-transaction positions stay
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
- The SQL Server cases against a real database are ignored and need an
  isolated SQL Server; its unit, metadata and compile-only checks do not
  replace them.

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
| [`bootstrap.rs`](../src/observability/bootstrap.rs) | A query's bootstrap trace (`BootstrapTrace`) and a provider's snapshot read (`SnapshotRead`, the `bootstrap.snapshot` span) |
| [`query_transaction.rs`](../src/observability/query_transaction.rs) | Transient attribution of one query transaction (`QueryTransactionScope`) |
| [`detail_metrics.rs`](../src/observability/detail_metrics.rs) | Query and reaction subscription metrics |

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
Plugins log through the `log` facade. A `log` record bridged into `tracing`
keeps its own target (its `log.target` field, not the bridge's `log`), and the
SDK filters it by that target
([`telemetry/capture.rs`](../../components/plugin-sdk/src/telemetry/capture.rs)).
The Host keeps each record's original timestamp (`LogMessage::timestamp`) and
its target, attributes and trace context, with the graph ID, plugin kind and
generation, in `LogMessage::metadata`.

### Telemetry policy belongs to the instance, not the graph

`with_telemetry(TelemetryOptions)` on `DrasiLibBuilder` (or on `GraphBuilder`
for a direct graph) sets collection policy. The policy is not part of the
graph's topology or snapshots: it is an instance setting. A graph definition
can store it in `instance.telemetry`, which DrasiLib applies at build; each
setting the host gives in `TelemetryOptions` wins over the stored one, for that
process only (`TelemetryOptions::with_stored` in
[`telemetry.rs`](../src/observability/telemetry.rs)).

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
their telemetry is attributed to the owning transaction. Every library
exports the telemetry table, and its capability bits say which of spans,
metrics and logs it supports. For each one the profile asks for and the
library lacks, the Host keeps its own observations and logs a warning;
required plugin metrics fail before construction, and a malformed table is
refused at load. Any continuous model may declare query instrumentation
(`Factory::supports_query_instrumentation`, which the Host reads through the
table's `supports_query_factory` when the table advertises
`QUERY_OBSERVATIONS`) and report query observations; the Host and the SDK
refuse it from a factory of any other role
([`factory/requests.rs`](../../components/host-sdk/src/plugins/factory/requests.rs)).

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
in-process bindings used by the `DrasiLib` facades and query read APIs. Weak
bindings keep inspection from extending storage or component lifetimes or
keeping a replaced generation alive. `ComponentHandle::wait_created` and
`wait_started` wait for this same registry publication, with generation fencing.
Do not base `wait_created` or `wait_started` on the controller's internal
observation channel: it can wake before the registry has published the
component's configuration and read handles, so on a multi-thread runtime a
waiter could report readiness too early.

[`inspection.rs`](../src/graph/inspection.rs) provides read-only
snapshots, coalesced observations and bounded history (the latest 256
publications). `DrasiLib::inspect_graph()` returns a `GraphInspector` over the
instance's graph and `inspect_inventory()` its inventory, every continuous
model's internals included; `DrasiLib::graph()` returns a serializable
`component_graph::GraphSnapshot` (the instance ID, nodes and edges). Every
continuous model, a query included, is operated and
inspected through the general `*_continuous_model_*` API; there is no
query-only API. The event translator in
[`runtime/events.rs`](../src/graph/runtime/events.rs) derives the component
events (`ComponentEvent`, with `role` and `kind`) of sources, continuous
models and reactions synchronously from publication changes; it does not keep
a second lifecycle state machine.

Status publication shares the immutable desired snapshot, structurally shared
ordered observed maps and completed reports across that history. Registry maps
are structurally shared too. Component slots mark captured metadata dirty at construction and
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
run on both Tokio flavors. The regular (not ignored) tests separately enforce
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

The `source_schema` extension bounds a complete MessagePack reply to
1 MiB and a read to 30 seconds, with one active read slot per activation. Stop or
removal wakes retired reads, and an old guard cannot clear a new activation's slot
or retarget its worker. "Unsupported or no schema" and "the read failed" are
different outcomes; never substitute a factory configuration schema or an empty
success for a catalogue error. See the
[SDK read lifecycle](../../components/plugin-sdk/src/export/source_schema.rs),
[Host reader](../../components/host-sdk/src/plugins/services/source_schema.rs) and
[DrasiLib's source-schema inspection](../src/graph/runtime/inspection.rs).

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
| A persistent query refuses to start | Whether every source can replay from the saved progress, whether its state store's bundle supports atomic query output (`IndexBundle::atomic_result_transaction`; otherwise `QueryExecutionError::AtomicOutputUnsupported`), and the recovery policy |
| Subscriber is `Blocked` with a binding failure | An incompatible edge or dependency: compare the two [descriptions](#component-descriptions-and-connection-checks) named in the error |
| Reaction is `Running` but `Degraded` | A delivery being [retried in place](#reaction-delivery-failures); the failure holds the last error. Check `skipped_inputs` for a reaction that skips permanent failures. |
| A reaction connected to a query receives nothing | The edge's binding state and the output generation, then the reaction's input progress; results leave the graph only through reactions |
| A replayed event is skipped or applied twice | Immediate producer and query identity, logical versus transport sequence, receipt retention and handoff confirmation |
| A configuration request is refused | The `DefinitionError` issues: each names its location in the definition and what to change; a compatibility refusal names the requirement and its provider ([When the graph compares them](#when-the-graph-compares-them)) |
| A component is not created at start, the rest run | The [start check point](#when-the-graph-compares-them): the log names the component and the requirement this process cannot meet |
| Chained persistent query fails with a gap or an epoch change after a restart | The upstream's retained history and the downstream's committed input position ([chained persistent queries](#chained-persistent-queries)); `autoReset` repairs, `strict` fails |
| A subscriber fails with a clock regression | The producer's incarnation went below the one recorded from it: the producer's clock went back ([Incarnations](#incarnations-order-an-outputs-numberings)) |
| A store keeps data of a deleted component | `DrasiLib::pruning_status`: the owner may be held by an undelivered journal, be `Unreachable` or the store `Unlisted` ([pruning](#orphaned-data-is-pruned-at-start)) |
| Temporal result disappears after a restart | The committed future queue, bootstrap state and the due-work transaction; not only the timer notification |
| A slow subscriber causes apparent upstream inactivity | Pipe capacity, subscriber cursors and pending output; distinguish backpressure from a dead worker |
| CDC will not start or acknowledge further history | The source's [port view](#producer-port-views): each subscriber's state and saved position, `history_unheld` and the source's own position; then source cleanup |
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
| `GraphInventory` | The instance graph's coherent inventory, including queries, their helpers and shared resources |
| `QueryApi` | The optional read capability of a query: configuration, output and metrics |
| `InstanceGraph` (internal) | Owns the `DrasiLib` instance's graph task and its cleanup |
| `GraphQuery` (internal) | The generation-fenced API adapter for a query the instance graph owns; it has no evaluator or driver |

`DrasiLib::graph()` returns the serializable `component_graph::GraphSnapshot`,
not the engine's `graph::GraphSnapshot` above; `component_graph()` returns the weak, read-only `ComponentGraphView`, which has
no mutation methods and stores no runtime instances. The graph's tasks run on the
host's Tokio runtime, current-thread or multi-thread; there is no worker-count
setting and no thread per component. Independent graph nodes can run on
different workers, while calls to one component stay serialized. The inner steps
of a `TransactionModel` are not independent execution units.

### Identities

| Identity | What it distinguishes |
|---|---|
| `ComponentId` | An immutable UUID; also the component's graph-node key |
| `ComponentName` | Editable, case-sensitive metadata, unique among all the graph's components whatever their role |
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
existing component's safe metadata (`ComponentConflict`: UUID, name, role,
implementation identity, plugin identity, realization and lifecycle), never
its configuration or failure cause. Pending, failed and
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
    Creating --> Pending: graph shutdown
    Blocked --> Created: required wiring completes
    Blocked --> Creating: dependency available
    Blocked --> Pending: prepare reconstruction
    CreationFailed --> Pending: permitted retry or replacement
    Created --> Creating: update in place
    Created --> Blocked: incompatible connection
    Created --> Pending: replacement or graph shutdown
```

Only a retryable failure may be retried; a terminal one needs a changed
specification or removal. A creation that cannot be launched is
`CreationFailed` from whichever state it was in.

**Component execution, `ComponentLifecycle`.**

```mermaid
stateDiagram-v2
    [*] --> Stopped
    Stopped --> Starting: requested start
    Starting --> Running: start hook or readiness confirmation
    Starting --> Failed: startup fails
    Running --> Quiescing: request pause
    Starting --> Quiescing: pause before readiness
    Quiescing --> Quiesced: reach a processing boundary
    Quiescing --> Running: pause withdrawn
    Starting --> Quiesced: start completes held by a drain or an update
    Running --> Quiesced: held by a drain or a reconciliation
    Quiesced --> Running: resume without start hook
    Quiesced --> Starting: resume before readiness
    Starting --> Stopping: stop or cancellation
    Running --> Stopping: stop, replacement or removal
    Quiescing --> Stopping: stop supersedes pause
    Quiesced --> Stopping: stop requested
    Stopped --> Stopping: stop after it aborted a creation
    Failed --> Stopping: cleanup
    Failed --> Stopped: stop acknowledges the failure
    Failed --> Starting: start with nothing to stop
    Running --> Failed: processing fails
    Quiescing --> Failed: processing fails
    Stopped --> Failed: a dependency or a cleanup fails
    Stopping --> Stopped: stop hook succeeds
    Stopping --> Failed: stop fails
```

`Quiescing` is pausing and `Quiesced` paused. A failed operation, or damage to
the component's generation, makes it `Failed` from whichever state it is in;
the diagram shows the usual cases. A component is normally ready when its
start hook succeeds; one that needs later confirmation declares it and calls
`ComponentControl::ready`. Source exhaustion sets `exhausted` and closes the
output without calling the stop hook. `started` records readiness of the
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

When a component is replaced by a new generation, its events report
`Reconfiguring` ("Reconfiguring <kind>") first, then the new generation's
status. `Added` does not prove successful creation. A removed component is not kept as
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
| `ByteBoundedPipeConfig` | FIFO per stream bounded by envelope count and encoded bytes, with backpressure; one envelope larger than `max_bytes` is admitted only when nothing else is reserved |
| `BroadcastPipeConfig` | Bounded history with an explicit lag policy; no backpressure |
| `RetainedPipeConfig` with `MemoryEnvelopeStore` | Retained history inside the process |
| `RetainedPipeConfig` with `IndexedEnvelopeStore` | Durable acceptance and replay through a complete persistent index bundle |
| `RankedInputPipeConfig` | Keeps each producer's admitted order and selects among available heads by event time, input rank and sequence |
| `QosPipeConfig` | A subscriber endpoint of a shared `QosChannel` journal (see the [QoS reference](../../docs/reference/pipe-qos.md)) |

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
Supported mutations (`DesiredMutation`) set the whole topology; add,
replace, update, rename and remove components; connect and disconnect;
set subscriptions; add, rebind and remove resources and set their
dependencies; and restart and retry. Conflicting mutations are rejected
rather than queued.

| `RemovalPolicy` | Behavior |
|---|---|
| `Reject` | Refuse a change that breaks a required dependency |
| `Cascade` | Include the dependent components |
| `Orphan` | Keep an explicitly allowed unresolved relationship |
| `Drain` | Wait for a supported completed-handling boundary |

A reaction-only replacement can keep the input queued for it without
restarting upstream components. A pipe proves it is idle through
`PipeControl::is_idle`; queue metrics are not that proof. The commit and its
`ReconciliationReport` (`committed`, `failures`, `ensure_committed`) are
explained in
[Reconciliation changes an owned topology](#reconciliation-changes-an-owned-topology).

`GraphControl::force_cancel_components(revision, selection)` and its
`ForceCancellationReport` (`interrupted`, `cleanup`), and `GraphControl::cancel`,
are explained in
[Graceful stop and forced cancellation](#graceful-stop-and-forced-cancellation).

A rejected addition returns its supplied objects through
`GraphError::AdditionRejected`; take them back with `take()`, or let graph
disposal clean up the owned resources it transferred. Do not reduce that error
to a string. `Graph::shutdown` finishes component cleanup and `Graph::dispose`
also releases owned resource bindings; failed or cancelled cleanup keeps its
owner for a retry.

### Lifecycle budgets

Each budget is one absolute deadline covering lock admission and every later
phase; it is not restarted at each await. It bounds cooperative asynchronous
work only, not non-yielding code, an abort or a memory fault.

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

`DrasiLib::snapshot_configuration()` returns a summary per role
(`ConfigurationSnapshot`: the sources, continuous models and reactions, and
the edges between them). Its `ContinuousModelSnapshot` describes a continuous
model's configuration and status, not its output.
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
than replaying every intermediate publication. Supplied resources appear even
when unused; `ResourceHandle::with_shared_identity` deduplicates a shared
instance, and a state store the builder registers under several names binds
as one resource, under the lexically first name. Graph-as-data output omits configuration values, resolved secrets and
failure messages.

## Making and validating a change

A change is ready when it sits in the owning layer and has been measured and
tested at that layer's boundary. This section covers where a change belongs,
how to check its design against the formal models, how to measure the path it
changed, which tests protect each boundary, and what counts as qualification.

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
- Does the default memory-only path take on work or allocations for an unused
  feature?
- Does a producer compare positions only through its position policy, without
  assuming unrelated counters are comparable?
- Can reset or bootstrap retirement race source-owned I/O after graph
  polling is paused?

### Check the design against the formal models

[`lib/spec`](../spec/README.md) holds executable models of component
lifecycle, start groups, reconciliation, pipes, journals, catch-up and the
recovery chain. Each model states as named properties what this guide
promises, and TLC checks every reachable state of small instances. `make spec`
runs every check; it needs Quint and a JDK.

When a change touches one of these areas:

- Reproduce a defect in its model before fixing it. If the model allows the
  behavior, the design or a property is wrong. If the model forbids it, the
  code does not do what the model describes.
- Compare candidate fixes in the model until every property holds, then
  change the code.
- When the change alters behavior, change the model in the same pull request.

A model covers only its bounds, and no test links it to the code, so it adds
to the tests below rather than replacing them.

### Measure the path actually changed

The fast path should not allocate durable receipt ledgers, shared journal
reservations or management machinery unless they are selected. Large opt-in
async branches can enlarge every future even when disabled; boxing just those
branches avoids charging all other processing for them.

Use [`fast_path.rs`](../benches/fast_path.rs) for in-process work,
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

From the repository root, build the release bench binary and pass the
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
`make test`, which CI runs with `NEXTEST_PROFILE=ci`, runs the workspace under
cargo-nextest: every test in its own process, all in parallel. A test that
shares something outside its process, such as a fixed port, a fixed path or a
container, belongs in a serial test group in
[`.config/nextest.toml`](../../.config/nextest.toml) rather than in a serialized
suite. The `ci` profile never retries a failed test, so an intermittent failure
is a bug to fix. `make test-serial` runs the same tests one at a time under
libtest, to rule out parallelism.

Empty graphs and valid declarations waiting for connections are supported; keep
their positive construction checks separate from invalid-topology preflight
checks. Duplicate ports, incompatible connections, cycles and invalid cleanup
limits must still be rejected before pipes are created or components start.
`drasi-lib` can use a crate that depends on it only as a path-only
dev-dependency; a versioned one would be a publish cycle, which
`make check-publish-cycles` refuses. Its own tests use the Host SDK and the
query plugin this way, to run queries. Other end-to-end tests that need such
crates, for example the Host SDK with other plugins or the redb configuration
store, go in [`lib-integration-tests`](../../lib-integration-tests). State
store crates do not depend on `drasi-lib`, so its tests use them directly, for
example the RocksDB store with its `test-support` feature.

For progress and position interfaces, include the
[Host input-progress and position-policy suite](../../components/host-sdk/src/plugins/tests/input_progress.rs)
with freshly built independent libraries. For composed bootstrap, include the
[PostgreSQL/HTTP test](../../components/host-sdk/tests/postgres_http_bootstrap.rs)
on both Tokio flavors. It runs against a fresh Podman database and exercises
static and dynamic providers, a held HTTP snapshot with concurrent PostgreSQL
writes and a feedback fence, live input, restart and retirement hold and resume.
Follow its database and plugin prerequisites; a Rust-only mock is not equivalent
evidence.

For a new or changed plugin, run its role's
[conformance kit](#test-plugins-with-the-conformance-kits), and the Host-driven
tests for what the kit leaves out:

| Role | What to run |
|---|---|
| Source | `SourceConformance` linked, with its declared services bound, and against the built library (`LoadedTarget`, which binds no Host service); for a source with a paired provider, also `PairedBootstrapConformance` |
| Plain reaction | `ReactionConformance` linked and against the built library |
| Delivery reaction | `ReactionConformance::change_matrix`, the declaration checks and the Host SDK's delivery reaction tests |
| Volatile or transactional continuous model | `ContinuousModelConformance` |
| Stateful continuous model | `ContinuousModelConformance::stateful_declaration`, and the Host SDK's processing and query plugin suites for the runtime |
| Service | `ServiceConformance` |
| Bootstrap provider | `BootstrapConformance`, or `PairedBootstrapConformance` for a paired provider, with the Host SDK's bootstrap tests |
| State store | `StateStoreConformance` (feature `state-stores`), in the container suite for a store with a server |
| Secret store or identity provider | `secret_store_conformance` or `identity_conformance` |

Each role's reference plugin shows a complete run: the
[SQLite source](../../components/sources/sqlite/src/tests.rs) (its own kit and
the paired kit), the [HTTP reaction](../../components/reactions/http/src/tests/reaction.rs),
the [arithmetic](../../components/continuous-models/arithmetic/src/component.rs)
(volatile and transactional) and [view](../../components/continuous-models/view/src/tests.rs)
(stateful) continuous models, the
[SQLite snapshot provider](../../components/bootstrap-providers/sqlite/src/tests.rs),
the [RocksDB state store](../../components/state-stores/rocksdb/src/provider/factory.rs),
the [file secret store](../../components/secret_stores/file/src/tests.rs) and the
[test identity provider](../../components/identity-providers/test-fixture/src/tests.rs).
No service crate exists, so the service kit's own test proves it
([`testing/service.rs`](../../components/plugin-sdk/src/testing/service.rs)).

Use the connector-specific suites for source recovery behavior. They are
Host SDK test targets, because they build DrasiLib graphs: PostgreSQL
[row, snapshot and transaction cases](../../components/host-sdk/tests/postgres_components)
(target `postgres_components`, which `make test-postgres-plugins` runs with
the PostgreSQL plugins' own tests) and MySQL
[live replication](../../components/host-sdk/tests/mysql_replication) (target
`mysql_replication`, run by `make test-mysql-plugins`). The MySQL source's
definition test, which needs no database, is
[`mysql_components/definition.rs`](../../components/host-sdk/tests/mysql_components/definition.rs).
The PostgreSQL and MySQL source crates keep their kit-level cases in their own
`tests/conformance.rs`.
Check unequal snapshot positions and unrelated counters, the retention floor,
exact transaction effects, failure and cancellation, and explicit replacement.
Passing row output does not qualify whole-transaction output.

Use the [MySQL Host cases](../../components/host-sdk/tests/mysql_components/main.rs),
[SQLite Host cases](../../components/host-sdk/tests/sqlite_components/main.rs),
the [identity tests](../../components/host-sdk/src/plugins/services/identity/tests.rs)
and the [coordination cases](../../components/host-sdk/src/plugins/bootstrap/coordination/tests.rs).
Rebuild the libraries before dynamic runs and record their hashes. Cover both
Tokio flavors and real Server result and effect routes, secret rotation, partial
history, stale handles and failed or cancelled cleanup. SQL Server's database scenarios
are not qualified until they run against an isolated SQL Server; unit,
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
cargo test --locked --profile test-host -p drasi-host-sdk \
  --features test-support,registry,fetcher,watcher \
  --test network_loopback reaction_crash -- --test-threads=1
cargo test --locked -p lib-integration-tests --test middleware_durability
```

The Host SDK command uses the `test-host` profile that `make test` builds it in
with those features, so it reuses that build instead of rebuilding the plugin
crates. The middleware target exits the process before delivery, during partial
fan-out, and before and after delivery confirmation.

The query and merger parent drivers run a normal `DrasiLib` in a separate
process, check that its live RocksDB cannot be opened by another owner, kill it
with SIGKILL at selected persistence boundaries and verify the reopen. Query
cases cover reset and deprovisioning intent and partial wipes, strict refusal of
incomplete state, and explicit retry with exact rows, high-water marks and
generations. Merger cases cover admission, emission, journal handoff and
confirmation with exact buffered, output and receipt recovery. They are selected
cases, not every provider's wipe path or a production fault matrix.

RocksDB-backed admission QoS, retained inputs and shared journals have
process-crash coverage with eager and paged storage on both Tokio runtimes. The
[input crash matrix](../../lib-integration-tests/tests/input_crash_recovery.rs)
checks pending accepted frames, lost admission replies and reconstruction before
and after the query commit against exact identities, progress and outputs. It does
not qualify every provider and connector combination or power-loss behavior.
HTTP snapshots gain no durable or atomic replay guarantee, and a handled procedure
call is not an exactly-once external effect.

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
revision, the rebuilt binaries and plugin libraries, the stores, secret stores,
identity providers and bootstrap providers, the Tokio flavor and the platform. Record those with every result. A run against
an older revision, or a targeted result alone, is not evidence for new binaries.
Repeated profile executions are not unique-test counts, because many ignored
workers run through their parent drivers.

The remaining-work list keeps per-requirement evidence and unresolved
qualification rather than one overall readiness grade. The SQL Server
cases against a real database run only against an isolated SQL Server, and
count as qualification only once they have. Assess remaining connector conversions,
external-effect gaps, persistent-input-pipe combinations, bounded-read
limits and other open work for the deployment being changed. Do not describe all
persistent replay as missing when specific reopen cases pass, or describe
every combination as complete because one profile passed.

For a cross-cutting data-contract change, rerun the supported profiles and the
matching-built demonstrations that the change affects. A documentation-only edit
does not require rerunning runtime builds.

<a id="what-changed-from-componentgraph"></a>
<a id="translate-the-old-code-map-before-following-a-bug"></a>
<a id="appendix-map-from-the-componentgraph-based-design"></a>

## Appendix: map from the Component Graph design

This appendix is for engineers who know the Component Graph design of
`drasi-lib`. In that design, source, query and reaction managers coordinate
their runtime paths around a shared `ComponentGraph` that records component metadata, relationships,
runtime references and lifecycle history. That design also has registry-first
registration, Continuous Queries with persistent indexes and source checkpoints,
multiple subscribers and independently spawned query workers, so none of those are
specific to the Computation Graph. The difference is **who coordinates the work**. The
[capability comparison](componentgraph-vs-computationgraph.md) describes which
behavior is preserved, generalized or added.

| Concern | Component Graph design | Computation Graph |
|---|---|---|
| Execution | Managers coordinate their runtime paths around the shared graph | A graph controller owns component operations and connection lifecycles; the `DrasiLib` APIs adapt to it |
| Composition | Runtime paths specialized for sources, Continuous Queries and reactions | Typed ports and pipes compose sources, continuous models (queries among them), reactions, services and bootstrap providers |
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
continuous models, queries among them, and a continuous model can feed several
continuous models and reactions. One producer is reused, while each required subscriber keeps its own
progress owner and recovery boundary. This is separate from choosing a multicast
journal for the connecting pipes.

| Familiar place or responsibility | Owner in the Computation Graph and first files to inspect |
|---|---|
| Manager registration and object lookup | The configuration owner ([`management.rs`](../src/management.rs)) accepts definitions; [`graph/runtime.rs`](../src/graph/runtime.rs) assembles declarations; [`engine/registry.rs`](../src/graph/engine/registry.rs) publishes the authoritative objects and state; components are addressed by ID or by name |
| Query worker, subscription forwarders and future-queue reader | A graph definition's `drasi.continuous-model/query` entry, or [`pipeline.rs`](../src/graph/query/pipeline.rs) and the [Host query adapter](../../components/host-sdk/src/plugins/factory/query.rs) for `QueryConfig`, assemble resources and helpers; [`engine/processing.rs`](../src/graph/engine/processing.rs) runs nodes; the [query plugin](../../components/continuous-models/query/src/lib.rs) uses [shared execution](../../components/query-common/src/execution.rs) |
| Query-language evaluation | [`core/src/graph/query_adapter.rs`](../../core/src/graph/query_adapter.rs) calls the shared [`QueryEvaluator`](../../core/src/query/evaluator.rs) |
| Source and result channels | [`ranked.rs`](../src/graph/pipe/ranked.rs) merges a `QueryConfig` query's inputs, and a definition's query reads the pipe its entry names; pipes own per-connection acceptance and handling; results leave the graph through reactions, and the [output catalogue](../src/graph/output/catalogue.rs) serves their starting state |
| Component start, stop and status updates | [`engine/controller.rs`](../src/graph/engine/controller.rs) owns operations and the lifecycle hooks; registry publication drives [`runtime/events.rs`](../src/graph/runtime/events.rs) synchronously |
| Query persistence and output cache | The plugin SDK's stateful continuous model runtime keeps a query's current rows, retained history and recovery state ([`output.rs`](../../components/plugin-sdk/src/continuous_model/output.rs), [`recovery.rs`](../../components/plugin-sdk/src/continuous_model/recovery.rs), [`non_atomic.rs`](../../components/plugin-sdk/src/continuous_model/non_atomic.rs)) on top of the Host's processing service ([`processing/`](../../components/host-sdk/src/plugins/processing.rs)), which owns storage and transactions; there is no Host row mirror |

For example, fixing a missing source subscription still requires understanding
the source plugin. But adding a worker loop beside the graph would bypass the
graph's lifecycle, progress and cancellation rules rather than fix them.

The Component Graph design is pinned for reference: the
[`component_graph` module](https://github.com/drasi-project/drasi-core/blob/261b8d40d35ce203a7f4aaae0028956d76a8def4/lib/src/component_graph/mod.rs),
the [manager-owned query path](https://github.com/drasi-project/drasi-core/blob/261b8d40d35ce203a7f4aaae0028956d76a8def4/lib/src/queries/manager.rs)
and the [status-update loop in `lib_core.rs`](https://github.com/drasi-project/drasi-core/blob/261b8d40d35ce203a7f4aaae0028956d76a8def4/lib/src/lib_core.rs).
In this checkout, [`component_graph/graph.rs`](../src/component_graph/graph.rs)
contains `ComponentGraphView`, which holds a weak runtime reference and provides
read-only views; it is not a second mutable runtime.
