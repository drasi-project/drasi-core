# ComputationGraph components

Components are organized by role, with **one component or bootstrap-provider
family and role per crate**. A family's mode-specific factories share its library;
unrelated components do not. Build and load only the components your solution
uses; there is no standard or network bundle.
Each dynamic library owns its configuration, factory, implementation and export.
Shared crates contain helpers, not additional registered components.

The dynamic plugins depend on `drasi-plugin-sdk` alone and reach the
lightweight `drasi-contracts` and `drasi-core-types` packages through its
`contracts` and `types` re-exports, not `drasi-lib`. Only the query transformer depends
on the query engine and parsers. The SDK exposes
only supported plugin operations and borrowed host services. Reactions accept the standard graph-change schema from any source,
transformer or query ([reaction input contract](reactions/REACTION-INPUT.md)); a query-result
message does not require query execution. `make check-plugin-dependencies`
checks every plugin library independently, including its build dependencies.

| Role | Crate | Component kind / family modes | Hosting |
|---|---|---|---|
| Bootstrap | [drasi-bootstrap-http](bootstrap/http) | `drasi.network/http-bootstrap` | Dynamic or Rust SDK |
| Bootstrap | [drasi-bootstrap-mysql](bootstrap/mysql) | [Coordinated and standalone MySQL factories](bootstrap/mysql/README.md) | Dynamic or Rust SDK |
| Bootstrap | [drasi-bootstrap-mssql](bootstrap/mssql) | `drasi.mssql/coordinated-bootstrap`, `drasi.mssql/snapshot` | Dynamic or Rust SDK; qualification deferred |
| Bootstrap | [drasi-bootstrap-postgres](bootstrap/postgres) | `drasi.postgres/coordinated-bootstrap`, `drasi.postgres/coordinated-row-bootstrap`, `drasi.postgres/snapshot` | Dynamic or Rust SDK |
| Bootstrap | [drasi-bootstrap-sqlite](bootstrap/sqlite) | `drasi.sqlite/snapshot`, `drasi.sqlite/coordinated-bootstrap` | Dynamic or Rust SDK |
| Source | [drasi-source-counter](sources/counter) | `drasi.standard/volatile-counter` | Dynamic or Rust SDK |
| Source | [drasi-source-http](sources/http) | `drasi.network/http-source` | Dynamic or Rust SDK |
| Source and bootstrap | [drasi-source-mock](sources/mock) | `drasi.standard/mock`, `drasi.standard/mock-bootstrap` | Dynamic or Rust SDK; volatile synthetic data for tests and demos |
| Source | [drasi-source-grpc](sources/grpc) | `drasi.network/grpc-source` | Dynamic or Rust SDK |
| Source | [drasi-source-otel](sources/otel) | `drasi.network/otel-source` | Dynamic or Rust SDK |
| Source | [drasi-source-mysql](sources/mysql) | [Row and transaction source factories](sources/mysql/README.md) | Dynamic or Rust SDK |
| Source | [drasi-source-mssql](sources/mssql) | `drasi.mssql/changes` | Dynamic or Rust SDK; qualification deferred |
| Source | [drasi-source-postgres](sources/postgres) | `drasi.postgres/transactions`, `drasi.postgres/changes` | Dynamic or Rust SDK |
| Source | [drasi-source-sqlite](sources/sqlite) | `drasi.sqlite/changes`, `drasi.sqlite/transactions`, `drasi.sqlite/replay-transactions` | Dynamic or Rust SDK |
| Source | [drasi-source-bridge](sources/bridge) | `drasi.bridge/source` | Static Rust factory |
| Transformer | [drasi-transformer-middleware](transformers/middleware) | `drasi.standard/middleware`, `drasi.standard/stateful-middleware` | Dynamic or Rust SDK |
| Transformer | [drasi-transformer-view](transformers/view) | `drasi.standard/view` | Dynamic or Rust SDK; maintained view on the shared stateful transformer runtime |
| Transformer | [drasi-transformer-arithmetic](transformers/arithmetic) | `drasi.standard/arithmetic` | Dynamic or Rust SDK |
| Transformer | [drasi-transformer-query](transformers/query) | `drasi.query/indexed` | Dynamic or Rust SDK; explicit query factory adapter through Host |
| Transformer | [drasi-transformer-policy](transformers/policy) | `drasi.standard/policy` | Dynamic or Rust SDK; configured Rego decisions per input record, managed policy/data updates |
| Transformer | [drasi-transformer-optimization](transformers/optimization) | `drasi.standard/optimization` | Dynamic or Rust SDK; configured mixed-integer/linear model and what-if scenarios, solved in the background |
| Transformer | [drasi-transformer-geometry](transformers/geometry) | `drasi.standard/geometry` | Dynamic or Rust SDK; configured planar shapes and spatial relations between record sets |
| Reaction | [drasi-reaction-capture](reactions/capture) | `drasi.standard/capture` | Dynamic or Rust SDK |
| Reaction | [drasi-reaction-http](reactions/http) | `drasi.network/http-reaction`, `drasi.network/http-delivery` | Dynamic or Rust SDK |
| Reaction | [drasi-reaction-grpc](reactions/grpc) | `drasi.network/grpc-reaction` | Dynamic or Rust SDK |
| Reaction | [drasi-reaction-sse](reactions/sse) | `drasi.network/sse-reaction` | Dynamic or Rust SDK |
| Reaction | [drasi-reaction-log](reactions/log) | `drasi.standard/log` | Dynamic or Rust SDK |
| Reaction | [drasi-reaction-profiler](reactions/profiler) | `drasi.standard/profiler` | Dynamic or Rust SDK |
| Reaction | [drasi-reaction-storedproc-mysql](reactions/storedproc-mysql) | [MySQL stored-procedure factory](reactions/storedproc-mysql/README.md) | Dynamic or Rust SDK |
| Reaction | [drasi-reaction-storedproc-mssql](reactions/storedproc-mssql) | `drasi.mssql/storedproc` | Dynamic or Rust SDK; qualification deferred |
| Reaction | [drasi-reaction-storedproc-postgres](reactions/storedproc-postgres) | `drasi.postgres/storedproc` | Dynamic or Rust SDK |
| Reaction | [drasi-reaction-bridge](reactions/bridge) | `drasi.bridge/reaction` | Static Rust factory |
| Secret store provider | [drasi-secret-store-file](secret_stores/file) | `drasi.file/secret-store` | Dynamic or Rust SDK |
| Identity provider | [drasi-identity-test-fixture](identity/test-fixture) | `drasi.test/identity` | Dynamic or Rust SDK; tests only |
| Index provider | `drasi-index-rocksdb`, `drasi-index-garnet` (`provider::plugin()`) | `drasi.rocksdb/indexes`, `drasi.garnet/indexes` | Static only |

Production components follow the
[source standard](sources/SOURCE-GUIDE.md), the
[reaction standard](reactions/REACTION-GUIDE.md), the
[bootstrap provider standard](bootstrap/BOOTSTRAP-PROVIDER-GUIDE.md)
and the [transformer standard](transformers/TRANSFORMER-GUIDE.md).

Registration is not qualification. The selected MySQL and SQLite scopes have
real-library and Server qualification; SQL Server remains explicitly incomplete
under the user-approved database-test deferral. See the
[remaining-work inventory](../lib/docs/computation-graph-remaining-work.md#cw-44)
and each family guide for the tested scope and operating restrictions.
SQLite has no legacy reaction to migrate; no new SQLite reaction is implied by this
inventory.

The query plugin is the normal explicitly selected Host/Server query
implementation; its factories use the `drasi.query` family. The separate view component maintains middleware projections and
exact retractions, but does not advertise durability, replay/follow or
transaction participation. `scheduled_processing` is an optional
borrowed service, not another plugin or graph: its standalone profile requires
atomic persistent RocksDB. See each component/SDK guide for its actual limits.

## Build just one plugin

From the `drasi-core` workspace:

```sh
cargo build -p drasi-reaction-sse --features dynamic-plugin
```

Load `target/debug/libdrasi_reaction_sse.dylib` on macOS,
`libdrasi_reaction_sse.so` on Linux, or `drasi_reaction_sse.dll` on
Windows. This library exposes **only** `drasi.network/sse-reaction`; it does not
register HTTP/gRPC sources or reactions. Its dependency graph does not require their
component crates, gRPC, protobuf generation, `protoc`, `drasi-lib`, or the query
engine and query-language parsers.

Use the same command with another dynamic component's package name. Without
`dynamic-plugin`, its Rust `plugin()` definition is available without exporting
the C entrypoint. Pass that definition to
`drasi_host_sdk::plugins::PluginLibrary::from_definition(...)` to register the
same validated processing/bootstrap factories without loading a library file.
The two bridge endpoint crates retain their existing static
hosting contract: register the chosen crate's `factory()` in a normal
`FactoryRegistry`. They do not export a dynamic ABI.

For contributors, `make build-test-plugins` builds every separate plugin library
(each family's source, bootstrap and stored-procedure libraries, including HTTP
bootstrap) and the test fixtures.
These are build conveniences, not bundles.
Bootstrap-only libraries expose factories through the bootstrap extension, not
a dummy entry in the processing-component list.

## Inspect configuration

Each dynamic component publishes descriptions, defaults and supported values from
its own configuration declaration. With the plugins loaded in Drasi Server,
`GET /api/v1/plugins/computation` returns their version-qualified
`configurationSchemas`. The kind-schema endpoint and OpenAPI use the same schema.
`detailsAvailable` distinguishes these descriptions from an older binary's
field/type-only metadata.

For example, gRPC reaction `batchSize` is bounded to `1..=65536`, and the network
sources mark `authToken` and `tlsPrivateKeyPem` as secret fields. These
descriptions do not enable missing features. Rebuild the component library to
publish the new details; host and plugins must use plugin ABI 0.1.0 and the
UUID wire-version-1 contract. Libraries built for another plugin ABI major or
minor are rejected.

## Shared code and contracts

- [network-common](network-common) shares source admission/lifecycle, configuration
  validation and wire projection. Protocol dependencies are opt-in; it exports no
  factories.
- [bridge-common](bridge-common) shares protocol framing, transport, TLS, controls
  and durable mapping state. Actual source/reaction components and registration live
  in their own endpoint crates.
- [middleware-common](middleware-common) is the one middleware pipeline, declared
  kind list and `stream`/`middleware`/`pipeline` configuration shared by the
  middleware and view transformers; it exports no factories.
- [STANDARD.md](STANDARD-COMPONENTS.md) documents the counter/middleware/capture pipeline and
  arithmetic transaction contract.
- [NETWORK.md](network-common/NETWORK.md) documents the HTTP/gRPC wire, admission and completion
  contracts. The [SSE crate](reactions/sse) also has a standalone usage guide.

Existing implementation names, implementation version `"1"` and configuration
version `1` remain stable. New factory modes have distinct identities; consult
each family guide for its schemas, resource requirements and recovery boundaries.
The plugin ABI is **0.1.0**, including the six lifecycle operations and
separate management (assess/apply). Batching, query-snapshot, position-policy,
source-schema, source/bootstrap coordination and activation credentials remain
separately negotiated extensions.
Source/bootstrap coordination exposes no application SQL API. The plugin ABI
version is independent of the workspace package version and the legacy
Source/Reaction ABI.

Lifecycle hooks do not automatically make a component updateable. A factory
must opt into update planning, and the host must validate the requested data
handling against the actual graph. The counter supports interval changes that
preserve its emitted values and sequence. The query plugin can increase output
retention without replacing its evaluator or discarding history. It reports
`Recreate`/`Rebootstrap` for changed query semantics, but Core currently rejects
every such managed update: provider availability alone does not establish a safe
snapshot/live boundary or downstream reset. Initial bootstrap is unaffected.
The missing coordination is tracked in
[CW-92](../lib/docs/computation-graph-remaining-work.md#cw-92). See the
[Host lifecycle contract](host-sdk/README.md#component-lifecycle-and-managed-updates).

Every source kind serves any number of subscribers. Each subscriber has its
own pipe and saved position, so subscribing, stopping or unsubscribing one
never affects the others. A producer reads its own port view through
`source_progress` (the oldest position its running subscribers saved, kept by
the graph), never a subscriber's progress, and may export the optional
`position_policy_v1` extension to declare how its positions compare. A
returning persistent subscriber catches up through its bootstrap request: a
paired provider answers from the source's history (`open_catch_up`), or a
source that re-reads its live stream declares `reread_check`. The
[source standard](sources/SOURCE-GUIDE.md#declared-services) and the
[bootstrap provider standard](bootstrap/BOOTSTRAP-PROVIDER-GUIDE.md#catch-up)
give the rules. Standalone transformers and
handled reactions may opt into host-only volatile `input_progress`; transaction
participation remains a separate mode and does not make that tracker persistent.
The [Host resource guide](host-sdk/README.md#handled-input-progress-and-position-policy)
describes the slot and the position policy. Neither is needed for non-replay
graph fan-out.

## Migrating from the bundled libraries

The [migration note](../lib/docs/plugin-model-migration.md) maps the earlier
crate names, types and recipes to the current ones. Replace each old `drasi-computation-standard` or `drasi-computation-network`
artifact with the particular component libraries your graph uses. Remove the
obsolete bundle from the plugin directory so discovery cannot register both its
factories and their replacements.

Rust bridge hosts replace `drasi_computation_bridge::factories()` with the
individual endpoint crates' `factory()` calls. Their re-exported configuration
and resource types come from the same shared bridge crate, preserving host
resource type identity.

Each new dynamic plugin's identity is its package name, for example
`drasi-reaction-sse`. Readable `kind`/version references stay the same.
Expanded topology and transaction recipes also contain plugin provenance, so
they must be re-exported using the new factories. The new libraries deliberately
do not impersonate the old bundle identities. Do not rewrite processing state,
discard retained obligations or weaken provenance checks to bypass an
incompatible persisted definition.
