# Plugin catalogue

Every plugin in this repository and every kind it registers, with its role,
what it does, its ports, and links to its configuration and to the standard it
meets. Each kind's claims are in
[Capabilities: standard kinds](capabilities.md#standard-kinds); the plugin
ABI is in [Plugin interface](plugin-interface.md).

The developer guide teaches how to use plugins in
[Connect existing plugins](../../lib/docs/developer-guide/README.md#connect-existing-plugins)
and [Connect external systems](../../lib/docs/developer-guide/README.md#9-connect-external-systems),
and how to write them in
[Part V](../../lib/docs/developer-guide/README.md#part-v---extend-drasi-lib-with-plugins).

## Contents

- [How to read the tables](#how-to-read-the-tables)
- [Sources](#sources)
- [Bootstrap providers](#bootstrap-providers)
- [Continuous models](#continuous-models)
- [Reactions](#reactions)
- [Providers](#providers)
- [Test components](#test-components)
- [Hosting](#hosting)
- [Configuration schemas](#configuration-schemas)
- [Shared libraries](#shared-libraries)

## How to read the tables

- **Crate** is the package name, which is also the plugin ID. A crate holds
  one family: the kinds of one system and role, sharing one library.
- **Kinds** are the registered factory kinds. Every kind is implementation
  `1` and configuration version `1`.
- **Inputs and outputs** are the kind's ports. Every data port carries
  `drasi.graph-change` (`GraphChangeCodec`). A bootstrap provider's
  `snapshot` output connects to its source's `bootstrap` input. Providers have
  no ports: components name them.
- **Configuration** links the kind's fields, defaults, an example and its
  capabilities. **Standard** links the checklist its type meets.

## Sources

Standard: [source standard](../../components/sources/STANDARD.md).

| Crate | Kinds | Role | What it does | Inputs and outputs | Configuration |
|---|---|---|---|---|---|
| `drasi-source-bridge` | `drasi.bridge/source` | source | Receives graph changes from a `drasi.bridge/reaction` in another instance, over a Unix socket, a named pipe or mutual TLS | `out` | [CONFIGURATION](../../components/sources/bridge/CONFIGURATION.md) |
| `drasi-source-counter` | `drasi.standard/counter` | source | Emits a finite, volatile sequence of `Counter` nodes; an example source | `out` | [CONFIGURATION](../../components/sources/counter/CONFIGURATION.md) |
| `drasi-source-grpc` | `drasi.network/grpc-source` | source | Accepts graph changes over gRPC (`drasi.v1.SourceService`), optionally with durable admission | `out` | [CONFIGURATION](../../components/sources/grpc/CONFIGURATION.md) |
| `drasi-source-http` | `drasi.network/http-source` | source | Accepts graph changes over HTTP, through event routes or configured webhook routes | `out` | [CONFIGURATION](../../components/sources/http/CONFIGURATION.md) |
| `drasi-source-mock` | `drasi.standard/mock`, `drasi.standard/mock-bootstrap` | source, bootstrap provider | Generates synthetic `counter`, `generic` or `sensorReading` data on a timer, for tests and demos; the provider serves its starting state | `out`; `snapshot` | [CONFIGURATION](../../components/sources/mock/CONFIGURATION.md) |
| `drasi-source-mssql` | `drasi.mssql/changes` | source | Captures SQL Server row changes from CDC change tables | `out` | [CONFIGURATION](../../components/sources/mssql/CONFIGURATION.md) |
| `drasi-source-mysql` | `drasi.mysql/changes`, `drasi.mysql/untracked-transactions`, `drasi.mysql/transactions`, `drasi.mysql/positional-changes` | source | Reads the MySQL binlog: untracked row changes, untracked whole transactions, tracked whole transactions for any number of subscribers, or untracked `@N` rows (limited metadata) | `out` | [CONFIGURATION](../../components/sources/mysql/CONFIGURATION.md) |
| `drasi-source-otel` | `drasi.network/otel-source` | source | Receives OTLP exports over gRPC or HTTP and projects an allowlisted subset into a live service graph | `out` | [CONFIGURATION](../../components/sources/otel/CONFIGURATION.md) |
| `drasi-source-postgres` | `drasi.postgres/transactions`, `drasi.postgres/changes` | source | Reads PostgreSQL logical replication: whole commits, or one envelope per row change | `out` | [CONFIGURATION](../../components/sources/postgres/CONFIGURATION.md) |
| `drasi-source-sqlite` | `drasi.sqlite/changes`, `drasi.sqlite/transactions`, `drasi.sqlite/replay-transactions` | source | Captures writes to an embedded SQLite database: changes per commit, complete transactions, or complete transactions from a source-owned journal for any number of subscribers | `out` | [CONFIGURATION](../../components/sources/sqlite/CONFIGURATION.md) |

## Bootstrap providers

Standard: [bootstrap provider standard](../../components/bootstrap/STANDARD.md).
A *paired* provider takes no configuration and serves only a source that
declares its pairing protocol; the source's coordinator opens it. A
*standalone* snapshot serves any source and establishes no replay boundary.

| Crate | Kinds | Role | What it does | Inputs and outputs | Configuration |
|---|---|---|---|---|---|
| `drasi-bootstrap-http` | `drasi.network/http-bootstrap` | bootstrap provider | Reads a REST API's pages and maps each item to a node or relation; standalone | `snapshot` | [CONFIGURATION](../../components/bootstrap/http/CONFIGURATION.md) |
| `drasi-bootstrap-mssql` | `drasi.mssql/coordinated-bootstrap`, `drasi.mssql/snapshot` | bootstrap provider | Paired with `drasi.mssql/changes`: a subscriber's snapshot or its catch-up from the CDC tables; or a standalone read-only table snapshot | `snapshot` | [CONFIGURATION](../../components/bootstrap/mssql/CONFIGURATION.md) |
| `drasi-bootstrap-mysql` | `drasi.mysql/coordinated-bootstrap`, `drasi.mysql/snapshot` | bootstrap provider | Paired with `drasi.mysql/transactions`: a subscriber's snapshot or its catch-up from the binlog; or a standalone repeatable-read snapshot | `snapshot` | [CONFIGURATION](../../components/bootstrap/mysql/CONFIGURATION.md) |
| `drasi-bootstrap-postgres` | `drasi.postgres/coordinated-bootstrap`, `drasi.postgres/coordinated-changes-bootstrap`, `drasi.postgres/snapshot` | bootstrap provider | Paired with `drasi.postgres/transactions` or `drasi.postgres/changes`: a subscriber's snapshot or its catch-up; or a standalone read-only snapshot | `snapshot` | [CONFIGURATION](../../components/bootstrap/postgres/CONFIGURATION.md) |
| `drasi-bootstrap-sqlite` | `drasi.sqlite/coordinated-bootstrap`, `drasi.sqlite/snapshot` | bootstrap provider | Paired with `drasi.sqlite/replay-transactions`: a subscriber's snapshot or its catch-up from the journal; or a read-only file snapshot | `snapshot` | [CONFIGURATION](../../components/bootstrap/sqlite/CONFIGURATION.md) |

`drasi.standard/mock-bootstrap` is in `drasi-source-mock` and
`drasi.test/sequence-bootstrap` in `drasi-test-components`.

## Continuous models

Standard: [continuous model standard](../../components/continuous-models/STANDARD.md).
*Stateful* kinds run on the SDK's stateful continuous model runtime: on a
persistent store their output survives a restart and can be replayed.

| Crate | Kinds | Role | What it does | Inputs and outputs | Configuration |
|---|---|---|---|---|---|
| `drasi-continuous-arithmetic` | `drasi.standard/arithmetic` | continuous model | Computes `(value + add) * multiply` on one integer property; volatile alone, or a step of a host transaction | `in` → `out` | [CONFIGURATION](../../components/continuous-models/arithmetic/CONFIGURATION.md) |
| `drasi-continuous-geometry` | `drasi.standard/geometry` | continuous model, stateful | Maintains one record per pair of planar shapes that satisfies a spatial relation (`withinDistance`, `intersects`, `contains`, `within`) | `in` → `out` | [CONFIGURATION](../../components/continuous-models/geometry/CONFIGURATION.md) |
| `drasi-continuous-middleware` | `drasi.standard/middleware`, `drasi.standard/stateful-middleware` | continuous model; the second stateful | Runs a pipeline of stateless middleware (`decoder`, `map`, `parseJson`, `promote`, `relabel`) over each change; the stateful kind maintains the transformed current state | `in` → `out` | [CONFIGURATION](../../components/continuous-models/middleware/CONFIGURATION.md) |
| `drasi-continuous-optimizer` | `drasi.standard/optimization` | continuous model | Re-solves a declarative mixed-integer or linear model over its inputs in the background, with what-if scenarios, starting from its inputs' current state | `in` → `out` | [CONFIGURATION](../../components/continuous-models/optimizer/CONFIGURATION.md) |
| `drasi-continuous-policy` | `drasi.standard/policy` | continuous model | Evaluates a Rego policy for each current input and maintains one decision per input, starting from its inputs' current state | `in` → `out` | [CONFIGURATION](../../components/continuous-models/policy/CONFIGURATION.md) |
| `drasi-continuous-query` | `drasi.query/indexed` | Continuous Query, stateful | Runs a Cypher or GQL query continuously and publishes the changes to its result rows | `in` → `out` | [CONFIGURATION](../../components/continuous-models/query/CONFIGURATION.md) |
| `drasi-continuous-view` | `drasi.standard/view` | continuous model, stateful | Maintains a projection of the current input dataset through a middleware pipeline over complete images | `in` → `out` | [CONFIGURATION](../../components/continuous-models/view/CONFIGURATION.md) |

## Reactions

Standard: [reaction standard](../../components/reactions/STANDARD.md). Every
reaction accepts graph changes from any source, continuous model or query
([reaction input contract](../../components/reactions/REACTION-INPUT.md)).
A *delivery* kind uses the host's delivery tracking and requires
exactly-once input.

| Crate | Kinds | Role | What it does | Inputs and outputs | Configuration |
|---|---|---|---|---|---|
| `drasi-reaction-bridge` | `drasi.bridge/reaction` | reaction | Sends graph changes to a `drasi.bridge/source` in another instance | `in` | [CONFIGURATION](../../components/reactions/bridge/CONFIGURATION.md) |
| `drasi-reaction-capture` | `drasi.standard/capture` | reaction | Writes one envelope per line to a file; an example reaction | `in` | [CONFIGURATION](../../components/reactions/capture/CONFIGURATION.md) |
| `drasi-reaction-grpc` | `drasi.network/grpc-reaction`, `drasi.network/grpc-delivery` | reaction; the second delivery | Calls a receiver's `drasi.v1.ChangeService/ProcessChanges` with ordered, typed changes | `in` | [CONFIGURATION](../../components/reactions/grpc/CONFIGURATION.md) |
| `drasi-reaction-http` | `drasi.network/http-reaction`, `drasi.network/http-delivery` | reaction; the second delivery | Sends each change, or each batch, as an HTTP request shaped by optional templates | `in` | [CONFIGURATION](../../components/reactions/http/CONFIGURATION.md) |
| `drasi-reaction-log` | `drasi.standard/log` | reaction | Writes each change as one line, from a template or as JSON, to the host's logger, stdout or stderr | `in` | [CONFIGURATION](../../components/reactions/log/CONFIGURATION.md) |
| `drasi-reaction-profiler` | `drasi.standard/profiler` | reaction | Reads profiling metadata from query envelopes and periodically logs latency statistics | `in` | [CONFIGURATION](../../components/reactions/profiler/CONFIGURATION.md) |
| `drasi-reaction-sse` | `drasi.network/sse-reaction` | reaction | Serves changes to browsers over Server-Sent Events, and a snapshot of a bound output | `in` | [CONFIGURATION](../../components/reactions/sse/CONFIGURATION.md) |
| `drasi-reaction-storedproc-mssql` | `drasi.mssql/storedproc` | reaction, delivery | Calls SQL Server stored procedures for added, updated and deleted results; exactly once by default | `in` | [CONFIGURATION](../../components/reactions/storedproc-mssql/CONFIGURATION.md) |
| `drasi-reaction-storedproc-mysql` | `drasi.mysql/storedproc` | reaction, delivery | Calls MySQL stored procedures for added, updated and deleted results; exactly once by default | `in` | [CONFIGURATION](../../components/reactions/storedproc-mysql/CONFIGURATION.md) |
| `drasi-reaction-storedproc-postgres` | `drasi.postgres/storedproc` | reaction, delivery | Calls PostgreSQL procedures for added, updated and deleted results; exactly once by default | `in` | [CONFIGURATION](../../components/reactions/storedproc-postgres/CONFIGURATION.md) |

## Providers

Providers are named in a definition's `storage`, `secretStores` and
`identityProviders` sections and bound by name
([graph definition](graph-definition.md#stores-secret-stores-and-identity-providers),
[capabilities](capabilities.md#providers)). There is no separate provider
standard.

| Crate | Kinds | Role | What it does | Inputs and outputs | Configuration |
|---|---|---|---|---|---|
| `drasi-secret-store-file` | `drasi.file/secret-store` | secret store | Resolves `${secret:…}` references from one JSON file | none | [CONFIGURATION](../../components/secret_stores/file/CONFIGURATION.md) |
| `drasi-identity-test-fixture` | `drasi.test/identity` | identity provider | Returns fixed test credentials or a fixed failure; tests only, not published | none | [CONFIGURATION](../../components/identity/test-fixture/CONFIGURATION.md) |
| `drasi-index-rocksdb` | `drasi.rocksdb/indexes` | index provider | Keeps a store's indexes in RocksDB on local disk; provides `persistence` unless `temporary` | none | [CONFIGURATION](../../components/indexes/rocksdb/CONFIGURATION.md) |
| `drasi-index-garnet` | `drasi.garnet/indexes` | index provider | Keeps a store's indexes in a Garnet or Redis server; provides `persistence` when the server keeps data across a restart | none | [CONFIGURATION](../../components/indexes/garnet/CONFIGURATION.md) |

The instance's configuration store is a builder setting, not a plugin:
`drasi-config-store-redb`
([CONFIGURATION](../../components/config_stores/redb/CONFIGURATION.md)).

## Test components

`drasi-test-components` is one family across roles, for tests only: a test
drives its kinds together through one in-process control. It is not
published. Its script and control are in its
[README](../../components/testing/README.md) and its fields in its
[CONFIGURATION](../../components/testing/CONFIGURATION.md); each role's
standard applies.

| Kind | Role | What it does | Inputs and outputs |
|---|---|---|---|
| `drasi.test/sequence` | source | Emits a scripted sequence of row inserts, updates and deletes, one step at a time when a test asks | `out` |
| `drasi.test/sequence-bootstrap` | bootstrap provider | Serves the rows of its source's last emitted step | `snapshot` |
| `drasi.test/keyed-total` | continuous model, stateful | A per-group running total | `in` → `out` |
| `drasi.test/map-filter` | continuous model | A stateless filter and map | `in` → `out` |
| `drasi.test/recorder` | reaction | Records every change it receives, then completes it | `in` |
| `drasi.test/delivery-recorder` | reaction, delivery | The same, with the host's delivery tracking | `in` |
| `drasi.test/results-view` | reaction | Holds the current results of its inputs, starting from their producers' current contents | `in` |

## Hosting

| Plugins | How a host loads them |
|---|---|
| Sources, bootstrap providers, continuous models, reactions, the secret store, the identity fixture and the test components | Statically, by passing the crate's `plugin()` definition to `drasi_host_sdk::plugins::PluginLibrary::from_definition`, or dynamically, as the library the crate builds with the `dynamic-plugin` feature. Both declare the same factories |
| Index providers | Statically only, from `provider::plugin()`. They are not loadable libraries |

Each library holds only its own family. How to build one is in
[Build just one plugin](../../components/PLUGINS.md#build-just-one-plugin);
the ABI and loading rules are in [Plugin interface](plugin-interface.md).

## Configuration schemas

Each kind publishes its configuration schema: every field with its type,
default, range, description, secret and change marks. A host checks a
definition's `config` against it before anything is stored.

| Where | What |
|---|---|
| A kind's `CONFIGURATION.md` | The same fields, for reading |
| `Factory::configuration`, `BootstrapFactory::metadata`, `ProviderFactoryMetadata` | The schema in Rust |
| Drasi Server `GET /api/v1/plugins/computation` | `configurationSchemas`, version-qualified, for every loaded plugin. The kind-schema endpoint and the OpenAPI document use the same schema. `detailsAvailable` is false for a factory that publishes only field and type metadata |

Secret fields (for example `password`, `authToken`, `tlsPrivateKeyPem`) take
only secret references in a definition
([references](graph-definition.md#plugin-settings)).

## Shared libraries

These crates hold code the plugins share. They register no kinds.

| Crate | Holds |
|---|---|
| `drasi-plugin-sdk` | The plugin authoring API every plugin depends on, including the stateful continuous model runtime ([README](../../components/plugin-sdk/README.md)) |
| `drasi-plugin-abi` | The plugin ABI types ([README](../../components/plugin-abi/README.md)) |
| `drasi-host-sdk` | Loading plugins and hosting them in DrasiLib ([README](../../components/host-sdk/README.md)) |
| `drasi-contracts` | Messages, codecs, capabilities and configuration contracts shared by DrasiLib, hosts and plugins ([README](../../components/contracts/README.md)) |
| `drasi-network-common` | Source admission, lifecycle, validation and wire projection for the network plugins ([wire contract](../../components/network-common/NETWORK.md)) |
| `drasi-bridge-common` | Bridge framing, transport, TLS, controls and mapping state |
| `drasi-middleware-common` | The one middleware pipeline and its configuration, shared by the Continuous Middleware and Continuous View |
| `drasi-query-common` | Query definitions, configuration and validation shared by the linked and plugin query adapters |
| `drasi-storedproc-common` | The stored-procedure reaction and its destination-cursor protocol; each database supplies a backend |
| `drasi-template-common` | The template engine every templating reaction uses |
| `drasi-http-common`, `drasi-grpc-common` | HTTP content parsing and templates; the gRPC protocol |
| `drasi-mssql-common`, `drasi-mysql-common`, `drasi-postgres-common`, `drasi-sqlite-common` | Each system's element IDs, type mapping and change capture, shared by its source and bootstrap provider |
| `drasi-mapping-common`, `drasi-reaction-common` | The source payload mapping engine; shared reaction configuration and rendering |
| `drasi-index-common` | Storage models shared by the RocksDB and Garnet index providers |
| `drasi-instance-host` | Hosting DrasiLib instances, including isolation groups in child processes ([README](../../components/instance-host/README.md)) |
