# Plugin catalogue

Every plugin in this repository and every kind it registers, with its role,
what it does, its ports, and links to its configuration and to the standard it
meets. Each kind's claims are in
[Capabilities: standard kinds](capabilities.md#standard-kinds); the plugin
ABI is in [Plugin interface](plugin-interface.md).

DrasiLib registers its own kinds, which are not plugins and are not listed
here: `drasi.continuous-model/transaction`,
`drasi.continuous-model/transactional-middleware`,
`drasi.continuous-model/source-time-merge`, `drasi.source/configuration-changes`,
`drasi.source/topology` and the internal `drasi.source/query-scheduled`; the
application kinds `drasi.<role>/application` of the components and resources
the program supplies ([Application components](application-components.md));
and the state store kind `drasi.state-store/memory`. Their lists are in the
same capabilities section. The bridge kinds `drasi.source/bridge` and
`drasi.reaction/bridge` are not plugins either: they are DrasiLib's
[built-in bridge](#built-in-bridge), which a host links statically.

The developer guide teaches how to use plugins in
[Connect existing plugins](../../lib/docs/developer-guide/README.md#connect-existing-plugins)
and [Connect external systems](../../lib/docs/developer-guide/README.md#9-connect-external-systems),
and how to write, test and publish them in
[Part V](../../lib/docs/developer-guide/README.md#part-v---extend-drasi-lib-with-plugins).

## Contents

- [How to read the tables](#how-to-read-the-tables)
- [Sources](#sources)
- [Bootstrap providers](#bootstrap-providers)
- [Continuous models](#continuous-models)
- [Reactions](#reactions)
- [State stores, secret stores and identity providers](#state-stores-secret-stores-and-identity-providers)
- [Completion and recovery](#completion-and-recovery)
- [Catch-up and stopped history](#catch-up-and-stopped-history)
- [Database setup](#database-setup)
- [Test components](#test-components)
- [Hosting](#hosting)
- [Built-in bridge](#built-in-bridge)
- [Configuration schemas](#configuration-schemas)
  - [Settings structs](#settings-structs)
- [Shared libraries](#shared-libraries)

## How to read the tables

- **Crate** is the Cargo package name, linked to its README where it has one.
  A plugin library registers one or more kinds; the multi-role `drasi-mock`
  registers a source and bootstrap provider. Published names omit the
  package's `drasi-` prefix ([packaging](../identifiers.md#plugin-packaging)).
- **Kinds** are the registered factory kinds. Every kind is implementation
  `1` and configuration version `1`.
- **Inputs and outputs** are the kind's data ports. Every data port carries
  `drasi.graph-change` (`GraphChangeCodec`). The Host adds the bootstrap
  ports: a `bootstrap` input and a `snapshot` output on every source, a
  `bootstrap` input on a continuous model that initializes from its inputs
  and a `snapshot` output on one that serves its own output snapshots (not a
  projection of its input), and a bootstrap input for each snapshot input of
  a reaction. A bootstrap provider's `snapshot` output connects to its
  source's `bootstrap` input. Resource kinds have no ports: components name
  them.
- **Configuration** links the kind's fields, defaults, an example and its
  capabilities. **Standard** links the checklist its type meets.

## Sources

Standard: [source standard](../../components/sources/STANDARD.md).

| Crate | Kinds | Role | What it does | Inputs and outputs | Configuration |
|---|---|---|---|---|---|
| [`drasi-source-counter`](../../components/sources/counter/README.md) | `drasi.source/counter` | source | Emits a finite, volatile sequence of `Counter` nodes; an example source | `out` | [CONFIGURATION](../../components/sources/counter/CONFIGURATION.md) |
| [`drasi-source-github`](../../components/sources/github/README.md) | `drasi.source/github` | source | Admits signed GitHub webhook deliveries to a source-owned journal and reads the current state of repositories, issues, pull requests, reviews, checks, comments, workflow runs, releases and milestones, with the users, commits and labels they name and the links between them (from the REST and GraphQL APIs), as the [GitHub domain model](../../components/github-common/DOMAIN-MODEL.md); recovers failed deliveries from webhook delivery logs | `out` | [CONFIGURATION](../../components/sources/github/CONFIGURATION.md) |
| [`drasi-source-grpc`](../../components/sources/grpc/README.md) | `drasi.source/grpc` | source | Accepts graph changes over gRPC (`drasi.v1.SourceService`), optionally with durable admission | `out` | [CONFIGURATION](../../components/sources/grpc/CONFIGURATION.md) |
| [`drasi-source-http`](../../components/sources/http/README.md) | `drasi.source/http` | source | Accepts graph changes over HTTP, through event routes or configured webhook routes | `out` | [CONFIGURATION](../../components/sources/http/CONFIGURATION.md) |
| [`drasi-source-kubernetes`](../../components/sources/kubernetes/README.md) | `drasi.source/kubernetes` | source | Lists and watches discoverable Kubernetes resources, including CRDs, with a source-owned current-view snapshot and optional owner relations | `out` | [CONFIGURATION](../../components/sources/kubernetes/CONFIGURATION.md) |
| [`drasi-mock`](../../components/mock/README.md) | `drasi.source/mock`, `drasi.bootstrap-provider/mock` | source, bootstrap provider | Generates synthetic `counter`, `generic` or `sensorReading` data on a timer, for tests and demos; the provider serves a fixed batch of ten `Bootstrap` nodes in the namespace of the source it serves | `out`; `snapshot` | [CONFIGURATION](../../components/mock/CONFIGURATION.md) |
| [`drasi-source-mssql`](../../components/sources/mssql/README.md) | `drasi.source/mssql-changes` | source | Captures SQL Server row changes from CDC change tables | `out` | [CONFIGURATION](../../components/sources/mssql/CONFIGURATION.md) |
| [`drasi-source-mysql`](../../components/sources/mysql/README.md) | `drasi.source/mysql-changes`, `drasi.source/mysql-untracked-transactions`, `drasi.source/mysql-transactions`, `drasi.source/mysql-positional-changes` | source | Reads the MySQL binlog: untracked row changes, untracked whole transactions, tracked whole transactions for any number of subscribers, or untracked `@N` rows (limited metadata) | `out` | [CONFIGURATION](../../components/sources/mysql/CONFIGURATION.md) |
| [`drasi-source-otel`](../../components/sources/otel/README.md) | `drasi.source/otel` | source | Receives OTLP exports over gRPC or HTTP and projects an allowlisted subset into a live service graph | `out` | [CONFIGURATION](../../components/sources/otel/CONFIGURATION.md) |
| [`drasi-source-postgres`](../../components/sources/postgres/README.md) | `drasi.source/postgres-transactions`, `drasi.source/postgres-changes` | source | Reads PostgreSQL logical replication: whole commits, or one envelope per row change | `out` | [CONFIGURATION](../../components/sources/postgres/CONFIGURATION.md) |
| [`drasi-source-sqlite`](../../components/sources/sqlite/README.md) | `drasi.source/sqlite-changes`, `drasi.source/sqlite-transactions`, `drasi.source/sqlite-replay-transactions` | source | Captures writes to an embedded SQLite database: changes per commit, complete transactions, or complete transactions from a source-owned journal for any number of subscribers | `out` | [CONFIGURATION](../../components/sources/sqlite/CONFIGURATION.md) |

## Bootstrap providers

Standard: [bootstrap provider standard](../../components/bootstrap-providers/STANDARD.md).
A *paired* provider takes no configuration and serves only a source that
declares its pairing protocol; the source's coordinator opens it. A
*standalone* snapshot serves any source and establishes no replay boundary.

| Crate | Kinds | Role | What it does | Inputs and outputs | Configuration |
|---|---|---|---|---|---|
| [`drasi-bootstrap-provider-http`](../../components/bootstrap-providers/http/README.md) | `drasi.bootstrap-provider/http` | bootstrap provider | Reads a REST API's pages and maps each item to a node or relation; standalone. A snapshot that needs more than `maxPages` pages of an endpoint, or whose pagination repeats a request, fails | `snapshot` | [CONFIGURATION](../../components/bootstrap-providers/http/CONFIGURATION.md) |
| [`drasi-bootstrap-provider-github`](../../components/bootstrap-providers/github/README.md) | `drasi.bootstrap-provider/github-coordinated` | bootstrap provider | Paired with `drasi.source/github`: a subscriber's snapshot of the served repositories at the source's journal head, read again from GitHub while the source runs, or its catch-up from the journal | `snapshot` | [CONFIGURATION](../../components/bootstrap-providers/github/CONFIGURATION.md) |
| [`drasi-bootstrap-provider-kubernetes`](../../components/bootstrap-providers/kubernetes/README.md) | `drasi.bootstrap-provider/kubernetes-snapshot` | bootstrap provider | Independently lists selected Kubernetes resources with bounded pages, calls, bytes and duration; standalone, exact only with quiescent writers | `snapshot` | [CONFIGURATION](../../components/bootstrap-providers/kubernetes/CONFIGURATION.md) |
| [`drasi-bootstrap-provider-mssql`](../../components/bootstrap-providers/mssql/README.md) | `drasi.bootstrap-provider/mssql-coordinated`, `drasi.bootstrap-provider/mssql-snapshot` | bootstrap provider | Paired with `drasi.source/mssql-changes`: a subscriber's snapshot or its catch-up from the CDC tables; or a standalone read-only table snapshot | `snapshot` | [CONFIGURATION](../../components/bootstrap-providers/mssql/CONFIGURATION.md) |
| [`drasi-bootstrap-provider-mysql`](../../components/bootstrap-providers/mysql/README.md) | `drasi.bootstrap-provider/mysql-coordinated`, `drasi.bootstrap-provider/mysql-snapshot` | bootstrap provider | Paired with `drasi.source/mysql-transactions`: a subscriber's snapshot or its catch-up from the binlog; or a standalone repeatable-read snapshot | `snapshot` | [CONFIGURATION](../../components/bootstrap-providers/mysql/CONFIGURATION.md) |
| [`drasi-bootstrap-provider-postgres`](../../components/bootstrap-providers/postgres/README.md) | `drasi.bootstrap-provider/postgres-coordinated`, `drasi.bootstrap-provider/postgres-coordinated-changes`, `drasi.bootstrap-provider/postgres-snapshot` | bootstrap provider | Paired with `drasi.source/postgres-transactions` or `drasi.source/postgres-changes`: a subscriber's snapshot or its catch-up; or a standalone read-only snapshot | `snapshot` | [CONFIGURATION](../../components/bootstrap-providers/postgres/CONFIGURATION.md) |
| [`drasi-bootstrap-provider-sqlite`](../../components/bootstrap-providers/sqlite/README.md) | `drasi.bootstrap-provider/sqlite-coordinated`, `drasi.bootstrap-provider/sqlite-snapshot` | bootstrap provider | Paired with `drasi.source/sqlite-replay-transactions`: a subscriber's snapshot or its catch-up from the journal; or a read-only file snapshot | `snapshot` | [CONFIGURATION](../../components/bootstrap-providers/sqlite/CONFIGURATION.md) |

`drasi.bootstrap-provider/mock` is in `drasi-mock` and
`drasi.bootstrap-provider/test-sequence` in `drasi-test-components`.

## Continuous models

Standard: [continuous model standard](../../components/continuous-models/STANDARD.md).
*Stateful* kinds run on the SDK's stateful continuous model runtime: on a
persistent store their output survives a restart and can be replayed.

| Crate | Kinds | Role | What it does | Inputs and outputs | Configuration |
|---|---|---|---|---|---|
| [`drasi-continuous-model-arithmetic`](../../components/continuous-models/arithmetic/README.md) | `drasi.continuous-model/arithmetic` | continuous model | Computes `(value + add) * multiply` on one integer property; volatile alone, or a step of a `drasi.continuous-model/transaction` | `in` → `out` | [CONFIGURATION](../../components/continuous-models/arithmetic/CONFIGURATION.md) |
| [`drasi-continuous-model-geometry`](../../components/continuous-models/geometry/README.md) | `drasi.continuous-model/geometry` | continuous model, stateful | Maintains one record per pair of planar shapes that satisfies a spatial relation (`withinDistance`, `intersects`, `contains`, `within`) | `in` → `out` | [CONFIGURATION](../../components/continuous-models/geometry/CONFIGURATION.md) |
| [`drasi-continuous-model-middleware`](../../components/continuous-models/middleware/README.md) | `drasi.continuous-model/middleware`, `drasi.continuous-model/stateful-middleware` | continuous model; the second stateful | Runs a pipeline of stateless middleware (`decoder`, `map`, `parseJson`, `promote`, `relabel`) over each change; the stateful kind maintains the transformed current state | `in` → `out` | [CONFIGURATION](../../components/continuous-models/middleware/CONFIGURATION.md) |
| [`drasi-continuous-model-optimizer`](../../components/continuous-models/optimizer/README.md) | `drasi.continuous-model/optimizer` | continuous model | Re-solves a declarative mixed-integer or linear model over its inputs in the background, with what-if scenarios, starting from its inputs' current state; its output records are in its component ID's namespace | `in` → `out` | [CONFIGURATION](../../components/continuous-models/optimizer/CONFIGURATION.md) |
| [`drasi-continuous-model-policy`](../../components/continuous-models/policy/README.md) | `drasi.continuous-model/policy` | continuous model | Evaluates a Rego policy for each current input and maintains one decision per input, starting from its inputs' current state | `in` → `out` | [CONFIGURATION](../../components/continuous-models/policy/CONFIGURATION.md) |
| [`drasi-continuous-model-query`](../../components/continuous-models/query/README.md) | `drasi.continuous-model/query` | continuous model (`continuous_query: true`), stateful | Runs a Cypher or GQL query continuously and publishes the changes to its result rows | `in` → `out` | [CONFIGURATION](../../components/continuous-models/query/CONFIGURATION.md) |
| [`drasi-continuous-model-scheduler`](../../components/continuous-models/scheduler/README.md) | `drasi.continuous-model/scheduler` | continuous model, stateful | Fires the cron, one-time (`at`) and delay (`after`) schedules of `Schedule` nodes in their IANA time zones: a `Fire` row per due time, keeping each schedule's latest, with a catch-up policy for times missed while stopped, and a `ScheduleStatus` row per schedule | `in` → `out` | [CONFIGURATION](../../components/continuous-models/scheduler/CONFIGURATION.md) |
| [`drasi-continuous-model-view`](../../components/continuous-models/view/README.md) | `drasi.continuous-model/view` | continuous model, stateful | Maintains a projection of the current input dataset through a middleware pipeline over complete images | `in` → `out` | [CONFIGURATION](../../components/continuous-models/view/CONFIGURATION.md) |

## Reactions

Standard: [reaction standard](../../components/reactions/STANDARD.md). Every
reaction accepts graph changes from any source, continuous model or query
([reaction input contract](../../components/reactions/REACTION-INPUT.md)).
A *delivery* kind is handed its input one operation at a time by the Host
([Host services](plugin-interface.md#host-services)). It declares exactly-once
input, which the Host's `DeliveryRunner` records, or at-least-once input,
which keeps no Host record: its destination deduplicates a redelivery.

| Crate | Kinds | Role | What it does | Inputs and outputs | Configuration |
|---|---|---|---|---|---|
| [`drasi-reaction-capture`](../../components/reactions/capture/README.md) | `drasi.reaction/capture` | reaction | Writes one envelope per line to a file; an example reaction | `in` | [CONFIGURATION](../../components/reactions/capture/CONFIGURATION.md) |
| [`drasi-reaction-dashboard`](../../components/reactions/dashboard/README.md) | `drasi.reaction/dashboard` | reaction | Serves a browser dashboard from bounded per-input materialized views initialized by ordinary output snapshots, with atomic browser snapshot/tail attachment | `in` | [CONFIGURATION](../../components/reactions/dashboard/CONFIGURATION.md) |
| [`drasi-reaction-grpc`](../../components/reactions/grpc/README.md) | `drasi.reaction/grpc`, `drasi.reaction/grpc-delivery` | reaction; the second delivery | Calls a receiver's `drasi.v1.ChangeService/ProcessChanges` with ordered, typed changes | `in` | [CONFIGURATION](../../components/reactions/grpc/CONFIGURATION.md) |
| [`drasi-reaction-http`](../../components/reactions/http/README.md) | `drasi.reaction/http`, `drasi.reaction/http-delivery` | reaction; the second delivery | Sends each change, or each batch, as an HTTP request shaped by optional templates | `in` | [CONFIGURATION](../../components/reactions/http/CONFIGURATION.md) |
| [`drasi-reaction-log`](../../components/reactions/log/README.md) | `drasi.reaction/log` | reaction | Writes each change as one line, from a template or as JSON, to the host's logger, stdout or stderr | `in` | [CONFIGURATION](../../components/reactions/log/CONFIGURATION.md) |
| [`drasi-reaction-profiler`](../../components/reactions/profiler/README.md) | `drasi.reaction/profiler` | reaction | Reads profiling metadata from query envelopes and periodically logs latency statistics | `in` | [CONFIGURATION](../../components/reactions/profiler/CONFIGURATION.md) |
| [`drasi-reaction-sse`](../../components/reactions/sse/README.md) | `drasi.reaction/sse` | reaction | Serves changes to browsers over Server-Sent Events, and a snapshot of a bound output | `in` | [CONFIGURATION](../../components/reactions/sse/CONFIGURATION.md) |
| [`drasi-reaction-storedproc-mssql`](../../components/reactions/storedproc-mssql/README.md) | `drasi.reaction/mssql-storedproc` | reaction, delivery | Calls SQL Server stored procedures for added, updated and deleted results; exactly once by default | `in` | [CONFIGURATION](../../components/reactions/storedproc-mssql/CONFIGURATION.md) |
| [`drasi-reaction-storedproc-mysql`](../../components/reactions/storedproc-mysql/README.md) | `drasi.reaction/mysql-storedproc` | reaction, delivery | Calls MySQL stored procedures for added, updated and deleted results; exactly once by default | `in` | [CONFIGURATION](../../components/reactions/storedproc-mysql/CONFIGURATION.md) |
| [`drasi-reaction-storedproc-postgres`](../../components/reactions/storedproc-postgres/README.md) | `drasi.reaction/postgres-storedproc` | reaction, delivery | Calls PostgreSQL procedures for added, updated and deleted results; exactly once by default | `in` | [CONFIGURATION](../../components/reactions/storedproc-postgres/CONFIGURATION.md) |

<a id="providers"></a>

## State stores, secret stores and identity providers

Resources are named in a definition's `stateStores`, `secretStores` and
`identityProviders` sections and bound by name
([graph definition](graph-definition.md#stores-secret-stores-and-identity-providers),
[capabilities](capabilities.md#providers)). Standards:
[secret store](../../components/secret_stores/STANDARD.md),
[identity provider](../../components/identity-providers/STANDARD.md),
[state store](../../components/state-stores/STANDARD.md). Services follow the
[service standard](../../components/services/STANDARD.md).

| Crate | Kinds | Role | What it does | Inputs and outputs | Configuration |
|---|---|---|---|---|---|
| [`drasi-secret-store-file`](../../components/secret_stores/file/README.md) | `drasi.secret-store/file` | secret store | Resolves `${secret:…}` references from one JSON file, read when the store opens and again at every request, so a changed value is used the next time a component that references it is built, with no rebuild of the store | none | [CONFIGURATION](../../components/secret_stores/file/CONFIGURATION.md) |
| [`drasi-identity-provider-github-app`](../../components/identity-providers/github-app/README.md) | `drasi.identity-provider/github-app` | identity provider | Issues GitHub App installation tokens that reach only the requested repository, or an owner's configured repositories, and optionally the App's own JWT; refuses other destinations and caches each token until shortly before it expires | none | [CONFIGURATION](../../components/identity-providers/github-app/CONFIGURATION.md) |
| [`drasi-identity-provider-test-fixture`](../../components/identity-providers/test-fixture/README.md) | `drasi.identity-provider/test` | identity provider | Returns fixed test credentials or a fixed failure; tests only, not published | none | [CONFIGURATION](../../components/identity-providers/test-fixture/CONFIGURATION.md) |
| [`drasi-state-store-rocksdb`](../../components/state-stores/rocksdb/README.md) | `drasi.state-store/rocksdb` | state store | Keeps indexed and key-value state in RocksDB; provides `indexedState`, `keyValueState`, and `persistence` unless `temporary`. Lists and erases its owners' databases for orphan pruning (`inventory`, `erase_owner`) | none | [CONFIGURATION](../../components/state-stores/rocksdb/CONFIGURATION.md) |
| [`drasi-state-store-garnet`](../../components/state-stores/garnet/README.md) | `drasi.state-store/garnet` | state store | Keeps indexed and key-value state in Garnet or Redis; provides both storage services, and `persistence` when its configuration declares that the server keeps data across a restart (`durability: processRestart`). Connects to a `redis://` `connectionString` that holds no credentials (`rediss://` is refused: this build includes no TLS), and authenticates with the secret `username` and `password` fields, both `runtime`. Lists and erases its owners' partitions for orphan pruning (`inventory`, `erase_owner`) | none | [CONFIGURATION](../../components/state-stores/garnet/CONFIGURATION.md) |

Every bundle a state store opens has a `BundleCleanup` (`IndexBundle::with_cleanup`)
that owns its outstanding work; durable pipes, shared storage, the source
time merge, durable middleware and delivery progress refuse a bundle without
one ([state store standard](../../components/state-stores/STANDARD.md)).

The instance's configuration store is a builder setting, not a plugin:
`drasi-config-store-redb`
([CONFIGURATION](../../components/config_stores/redb/CONFIGURATION.md)).

## Completion and recovery

What each kind completes, and what survives a failure or a restart. A
reaction's completion is `Handled` or `Accepted`
([Maintain an application view](../../lib/docs/developer-guide/README.md#4-maintain-an-application-view));
every plugin reaction also accepts `onPermanentFailure` (`stall` or `skip`);
the application reaction always stalls.

Deleting a component erases what the graph keeps for it, and the Host asks
the component to erase the state it owns outside the Host too
(`StateIntent::Erase`). The kinds that own such state declare
`erases_owned_state`: the PostgreSQL, SQL Server and SQLite sources, the
stored-procedure reactions, the stateful continuous models, and the built-in
bridge reaction. The PostgreSQL and SQL Server sources, the SQLite journal
source, the stored-procedure reactions and the bridge reaction also list it
for orphan pruning (`owned_state_inventory`).

**Sources**

| Kinds | Completion or recovery boundary |
|---|---|
| `drasi.source/http` | Accepted into a bounded volatile queue. With its admission bound to a persistent QoS channel, each event is committed before the response: at least once, or idempotently per client session and sequence. A batch reports its committed prefix |
| `drasi.source/grpc` | As for the HTTP source |
| `drasi.source/github` | A delivery is answered `202` only once it is committed to the source's journal; a failed or timed-out write answers `500`, so GitHub records the failure. A duplicate, an ignored repository or a `ping` is answered 2xx without a write; a refused request (signature, size, headers) 4xx; a paused or stopping source `503` with `Retry-After`. The journal is replayed to any number of subscribers from their positions, catches each returning one up through the paired provider, and failed deliveries are recovered from the delivery logs |
| `drasi.source/kubernetes` | Volatile observed current view and output identity. Initial and late subscribers take a coherent source-owned snapshot before its live suffix. Relists reconcile missed changes and deletions; no durable history or restartable-output guarantee |
| `drasi.source/otel` | Volatile acceptance by default; optional durable admission, but no bootstrap |
| `drasi.source/sqlite-{changes,transactions,replay-transactions}` | `changes` and `transactions` are volatile; `replay-transactions` replays a source-owned journal to any number of subscribers and, with `coordinatedSnapshot`, catches each returning one up from it |
| `drasi.source/postgres-transactions`, `drasi.source/postgres-changes` | Any number of subscribers; with a coordinated snapshot, each is caught up from a temporary slot copy when it returns. The whole-commit factory needs an atomic persistent query |
| `drasi.source/mysql-{changes,untracked-transactions,transactions,positional-changes}` | `transactions` needs durable progress, serves any number of subscribers and, with `startFrom: snapshot`, catches each returning one up from the binary log; `changes`, `untracked-transactions` and `positional-changes` restart from `startFrom` |
| `drasi.source/mssql-changes` | Any number of subscribers; its port view is as durable as the storage bound to `source_progress` |
| `drasi.source/counter` | Volatile. A counter built again starts its values and element IDs again from `start`, while in the same process its `out` numbering continues above the port's sequence floor (`output_sequence_floors`). A live counter takes only an `intervalMs` change (at most `86400000`, one day), inside a completed Pause or while stopped; any other change builds a new counter |

**Continuous models**

| Kinds | Recovery |
|---|---|
| `drasi.continuous-model/query` | Volatile with an in-memory store. With a persistent store, it commits indexes, results and retained output together by default, and replays unconfirmed output after a restart |
| `drasi.continuous-model/scheduler` | The query's recovery: volatile in memory, or with a persistent store it commits its schedules, fires and retained output together and replays unconfirmed output after a restart, with the same fire IDs; after a stop, each schedule's `catchUp` decides which missed times fire |
| `drasi.continuous-model/middleware` | Stateless; its current state is its input's, transformed on read |
| `drasi.continuous-model/stateful-middleware` | The query's recovery: volatile in memory, or with a persistent store it commits state and retained output together and replays unconfirmed output after a restart |
| `drasi.continuous-model/view` | The query's recovery: volatile in memory, or with a persistent store it commits its inputs, output associations and retained output together and replays unconfirmed output after a restart |
| `drasi.continuous-model/policy` | Volatile, with memory-backed snapshots |
| `drasi.continuous-model/optimizer` | Volatile |
| `drasi.continuous-model/geometry` | The query's recovery: volatile in memory, or with a persistent store it commits its inputs, memberships, records and retained output together and replays unconfirmed output after a restart |
| `drasi.continuous-model/arithmetic` | Volatile: each output carries the model's own producer identity, new at every construction and scoped to the instance and graph, and its own progress boundary (`outputProgress: Origin`). It can be a step of a `drasi.continuous-model/transaction` |

**Reactions**

| Kinds | Completion |
|---|---|
| `drasi.reaction/http` | `Handled` when the destination returns a configured success status. Each delivery is one attempt; the graph retries a retryable failure. Each request carries a stable `x-drasi-delivery-id` |
| `drasi.reaction/http-delivery` | A delivery reaction (`DeliveryRunner`), complete only on an exact `200` that echoes the batch identity. The reference receiver, `HttpDeliveryEndpoint`, is in [`drasi-http-delivery-receiver`](../../components/http-delivery-receiver/README.md), which an application hosts beside a DrasiLib `DeliveryRunner`; it is not a plugin |
| `drasi.reaction/grpc` | `Handled` when the receiver returns `success=true` with an exact `items_processed` count |
| `drasi.reaction/grpc-delivery` | A delivery reaction (`DeliveryRunner`): each operation completes on an exact acknowledgement, and a replay repeats none that completed |
| `drasi.reaction/sse` | `Accepted` into a volatile broadcast; clients receive only what is sent while they are connected |
| `drasi.reaction/dashboard` | `Accepted` into its bounded volatile per-alias view. Starting-state snapshots precede readiness; browser snapshot/tail attachment is atomic. Overflow fails explicitly; lagged browser clients resynchronize |
| `drasi.reaction/log` | `Handled` after the lines are emitted |
| `drasi.reaction/capture` | `Handled` after write and flush, not fsync; replay can append duplicates |
| `drasi.reaction/profiler` | `Handled` |
| `drasi.reaction/{postgres,mysql,mssql}-storedproc` | A delivery reaction: exactly once through the Host's `DeliveryRunner` by default, or with `deliveryGuarantee: atLeastOnce` with no Host record. Each call commits in one transaction with the reaction's delivery progress in the destination (its cursor row), so a replay does not repeat it; a procedure that commits or rolls back on its own is refused. Under `skip`, an undeliverable operation is recorded in a dead-letter table |
| An [application callback or channel](../../lib/src/application/reaction.rs), in process only | Callback completion or bounded channel acceptance; a permanent failure always stalls |

## Catch-up and stopped history

How a database source catches up a persistent query that returns behind it,
and how much history it keeps while every subscriber is stopped. The guide
teaches both in
[Subscribe, restart and catch up](../../lib/docs/developer-guide/README.md#subscribe-restart-and-catch-up).

| Source | How a returning subscriber catches up | History kept while every subscriber is stopped |
|---|---|---|
| PostgreSQL | Reads a temporary copy of the source's replication slot; the source's own stream is untouched | [`stoppedHistoryLimitBytes`](../../components/sources/postgres/CONFIGURATION.md): WAL behind the server's WAL end, 1 GiB by default |
| MySQL | Opens a second, finite binlog reader at the saved position | The server's binlog expiry, [`binlog_expire_logs_seconds`](../../components/sources/mysql/CONFIGURATION.md) |
| SQL Server | Reads the CDC change tables on its own connection | The [CDC cleanup retention](../../components/sources/mssql/CONFIGURATION.md), three days by default |
| SQLite | Reads the source's journal a page at a time, between the source's other work | [`stoppedHistoryLimitBytes`](../../components/sources/sqlite/CONFIGURATION.md): journal bytes, by default up to `maxJournalBytes`; a full journal retires its oldest transactions |
| GitHub | Reads the source's journal a page at a time, beside the live stream | [`stoppedHistoryLimitBytes`](../../components/sources/github/CONFIGURATION.md): journal bytes, by default up to `maxJournalBytes`; a full journal releases its oldest records |

A query that returns behind the released history takes a new snapshot
(AutoReset) or fails (Strict).

## Database setup

| Database | Required setup |
|---|---|
| [SQLite](../../components/sources/sqlite/CONFIGURATION.md#prerequisites) | The source owns the database connection: writes go through its REST API or, when the crate is linked, its Rust handle. The journal factory (`sqlite-replay-transactions`) needs durable progress (its `source_progress` binding on a store that provides `persistence`), and both transaction factories a transaction-enabled query (`sourceTransactions`); paired initialization needs `coordinatedSnapshot: true` and a paired provider node on the source's `bootstrap` input |
| [PostgreSQL](../../components/sources/postgres/CONFIGURATION.md#server-prerequisites) | PostgreSQL 13 or later (15 for coordinated snapshots), `wal_level = logical`, a publication of inserts, updates and deletes without truncate, keyed tables, and a replication slot that the source creates or an operator provides |
| [MySQL](../../components/sources/mysql/CONFIGURATION.md#server-prerequisites) | MySQL 8.0.20 or later (5.7.9 for positional factories), row-based binary logging with full row images, and binary-log retention that covers the slowest subscriber; MariaDB is not supported. The standalone snapshot (`mysql-snapshot`) takes only the connection, TLS, table and protocol-limit settings it shares with the source, and `labels`: it refuses each of the source's replication, start, transaction and reconnect settings at that key ("is not a setting of a standalone MySQL snapshot"), and requires an explicit `tables` |
| [SQL Server](../../components/sources/mssql/CONFIGURATION.md#server-prerequisites) | SQL Server 2016 or later, or Azure SQL, with change data capture enabled on the database and each selected table, its capture job running, and the documented permissions. Every snapshot, paired or standalone, reads under snapshot isolation and needs `ALLOW_SNAPSHOT_ISOLATION ON`; a gap-free paired snapshot also needs an administrator-provisioned barrier table (`barrierTable`). The standalone snapshot (`mssql-snapshot`) takes only the connection, encryption, timeout, table and page settings it shares with the source, and `labels` and `stopTimeoutMs`: it refuses each of the source's own settings (`barrierTable`, `startPosition`, `pollIntervalMs`, `reconnectBudgetMs`, `serverTimeZone`) at that key ("is not a setting of a read-only SQL Server snapshot"), and, having no activation credentials, requires `user`, `password` and an explicit `tables`. Each refusal names its setting when the graph asks for the provider's description |

Registering a factory does not qualify it. Selected MySQL and SQLite factories
are qualified statically linked, as rebuilt libraries and through Drasi Server,
on both Tokio runtime flavors. The PostgreSQL source, bootstrap and procedure
libraries have a live container suite that runs them statically linked and as
built libraries. The SQL Server libraries are verified only by unit tests and
database-free Host checks, and are not qualified against a real server
([status](../../components/sources/mssql/README.md#qualification)).

Choose the MySQL positional factories explicitly for servers without full row
metadata, such as MySQL 5.7. They name properties by column position (`@N`),
need explicit key positions, fence the source when a selected table's catalog
changes, and offer no coordinated snapshot. MySQL positions are binary-log
positions, so a failover to another server needs a new source. Procedure
templates bind every value as a parameter rather than interpolating SQL.

## Test components

`drasi-test-components` is one plugin across roles, for tests only: a test
drives its kinds together through one in-process control. It is not
published. Its script and control are in its
[README](../../components/testing/README.md) and its fields in its
[CONFIGURATION](../../components/testing/CONFIGURATION.md); each role's
standard applies.

| Kind | Role | What it does | Inputs and outputs |
|---|---|---|---|
| `drasi.source/test-sequence` | source | Emits a scripted sequence of row inserts, updates and deletes, one step at a time when a test asks | `out` |
| `drasi.bootstrap-provider/test-sequence` | bootstrap provider | Serves the rows of its source's last emitted step | `snapshot` |
| `drasi.continuous-model/test-keyed-total` | continuous model, stateful | A per-group running total | `in` → `out` |
| `drasi.continuous-model/test-map-filter` | continuous model | A stateless filter and map | `in` → `out` |
| `drasi.reaction/test-recorder` | reaction | Records every change it receives, then completes it | `in` |
| `drasi.reaction/test-delivery-recorder` | reaction, delivery | The same, with the Host's delivery tracking | `in` |
| `drasi.reaction/test-results-view` | reaction | Holds the current results of its inputs, starting from their producers' current contents | `in` |

`drasi-github-simulator` is an upstream-system test/demo tool, not a plugin.
It lives in [test-infra](https://github.com/drasi-project/test-infra) at
`simulators/github/`: its binary, control API, schemas, examples and recorded
contracts move together. In-process component tests use the shared
`drasi-github-common` fake through its optional `test-support` feature.

## Hosting

| Plugins | How a host loads them |
|---|---|
| Sources, bootstrap providers, continuous models, reactions, the secret store, the identity providers and the test components | Statically, by passing the crate's `plugin()` definition to `drasi_host_sdk::plugins::PluginLibrary::from_definition`, or dynamically, as the library the crate builds with the `dynamic-plugin` feature. Both declare the same factories |
| State stores | Statically only, from `provider::plugin()`; RocksDB also offers `provider::plugin_with(budget)`, whose stores share a memory budget the host owns unless a store sets `memoryBudgetBytes`. They are not loadable libraries |

Each library holds its declared factories. How to build one is in
[Build just one plugin](../../components/PLUGINS.md#build-just-one-plugin);
the ABI and loading rules are in [Plugin interface](plugin-interface.md).

## Built-in bridge

[`drasi-bridge`](../../components/bridge/README.md) (`components/bridge`) is
DrasiLib's built-in bridge: internal infrastructure, not a plugin. The plugin
standards don't govern it, and it is never built, published or loaded as a
plugin library. A bridge reaction and a bridge source connect two DrasiLib
instances: DrasiLib generates a pair for every connection that crosses an
isolation boundary into a child instance, and an author declares a pair to
link instances hosted separately. A host that must resolve the bridge kinds
links the crate statically and registers its factories with
`PluginLibrary::from_definition(drasi_bridge::built_in()?)`: the instance host
and the child instances it runs, and Drasi Server. Its endpoints are built on
the plugin SDK, so the Host drives them through the same ABI tables as any
statically linked component. Its guarantees are in
[DESIGN](../../components/bridge/DESIGN.md) and its settings in
[CONFIGURATION](../../components/bridge/CONFIGURATION.md).

| Kind | Role | What it does | Inputs and outputs | Completion or recovery |
|---|---|---|---|---|
| `drasi.source/bridge` | source | Receives graph changes from a `drasi.reaction/bridge` in another instance, over a Unix socket, a named pipe or mutual TLS | `out` | A volatile link accepts into a bounded queue; a durable link admits through the Host's source admission into a dedicated journal. A `Drain` stop takes no new connection or frame and lets the admission in flight finish and answer; an `Abort` stop cancels at once |
| `drasi.reaction/bridge` | reaction | Sends graph changes to a `drasi.source/bridge` in another instance; a volatile link also carries its producer's current contents | `in` (a snapshot input) | `Handled` once the receiving source has admitted the change: into its bounded queue on a volatile link, or into its journal on a durable link. A durable sender keys its mapping on the producer's durable identity and requires exactly-once input, so a replayed change is never admitted twice |

## Configuration schemas

Each kind publishes its configuration schema: every field with its type,
default, range, description, secret and change marks. DrasiLib checks a
definition's `config` against it before anything is stored.

| Where | What |
|---|---|
| A kind's `CONFIGURATION.md` | The same fields, for reading |
| `Factory::configuration`, `BootstrapFactoryMetadata` (`configuration` and its field `details`), `ProviderFactoryMetadata` | The schema in Rust |
| Drasi Server `GET /api/v1/plugins/kinds` | Every registered kind under its definition section, with its configuration version, schema name, presentation and four capability lists |
| Drasi Server `GET /api/v1/plugins/kinds/{kind}/schema` | The JSON Schema of the kind's `config`, for each registered version |
| Drasi Server `GET /api/v1/instances/{instanceId}/definition/schema` | The instance's graph definition schema, composed from the registered factories: one `config` schema per kind (`DrasiLib::definition_schema`) |
| A plugin's `settings` module | Rust structs generated from the schema, for DrasiLib's builder ([Settings structs](#settings-structs)) |

Secret fields (for example `password`, `authToken`, `tlsPrivateKeyPem`) take
only a secret or environment reference (`${secret:NAME}` or `${env:NAME}`) in
a definition ([references](graph-definition.md#plugin-settings)).

### Settings structs

`drasi_plugin_sdk::settings::generate(&plugin)` turns the schemas of a
plugin's source, continuous model and reaction kinds into Rust structs for
DrasiLib's builder (`with_source`, `with_continuous_model`, `with_reaction`;
[builder settings](settings.md#builder-settings)). A plugin keeps the
generated file, usually `src/settings.rs`, current from one test that calls
`settings::check(&plugin()?, path)`: a stale file is rewritten and the test
fails once, so the change is committed. A struct is named `<Name><Role>`
after the kind (`drasi.source/counter` is `CounterSource`, `drasi.reaction/log`
is `LogReaction`), or `Continuous<Name>` for a continuous model
(`drasi.continuous-model/query` is `ContinuousQuery`). It has one public
field for each setting an author writes, and writes its kind and version to
its entry; bootstrap providers and services get none.

| Crate | Structs |
|---|---|
| `drasi-source-counter` | `drasi_source_counter::settings::CounterSource` |
| `drasi-source-http` | `drasi_source_http::settings::HttpSource` |
| `drasi-continuous-model-query` | `drasi_continuous_model_query::settings::ContinuousQuery` |
| `drasi-reaction-log` | `drasi_reaction_log::settings::LogReaction` |

## Shared libraries

These crates hold code the plugins share. They register no kinds.

| Crate | Holds |
|---|---|
| `drasi-plugin-sdk` | The plugin authoring API every plugin depends on, including the stateful continuous model runtime ([README](../../components/plugin-sdk/README.md)) |
| `drasi-plugin-abi` | The plugin ABI types ([README](../../components/plugin-abi/README.md)) |
| `drasi-host-sdk` | Loading plugins and hosting them in DrasiLib ([README](../../components/host-sdk/README.md)) |
| `drasi-contracts` | Messages, codecs, capabilities and configuration contracts shared by DrasiLib, hosts and plugins ([README](../../components/contracts/README.md)) |
| `drasi-network-common` | Source admission, lifecycle, validation and wire projection for the network plugins ([wire contract](../../components/network-common/NETWORK.md)) |
| [`drasi-kubernetes-common`](../../components/kubernetes-common/README.md) | Kubernetes selection, connection, discovery, permissions, object identities, typed properties and owner relations shared by the source and standalone snapshot provider |
| `drasi-middleware-common` | The one middleware pipeline and its configuration, shared by the Continuous Middleware and Continuous View |
| `drasi-query-common` | Query-component behavior shared by the query plugin and DrasiLib's query APIs |
| `drasi-storedproc-common` | The stored-procedure reaction and its destination-cursor protocol; each database supplies a backend |
| `drasi-template-common` | The template engine every templating reaction uses |
| `drasi-http-common`, `drasi-grpc-common` | HTTP payload parsing, the source mapping templates and the outbound HTTP clients; the gRPC wire contracts |
| `drasi-github-common` | GitHub's element IDs and domain model, REST/GraphQL client, webhook verification and authentication, with an optional in-process test fake; no plugin kinds ([README](../../components/github-common/README.md), [domain model](../../components/github-common/DOMAIN-MODEL.md)) |
| `drasi-mssql-common`, `drasi-mysql-common`, `drasi-postgres-common`, `drasi-sqlite-common` | Each system's element IDs, type mapping and change capture, shared by its source and bootstrap provider |
| `drasi-mapping-common`, `drasi-reaction-common` | The source payload mapping engine; the route template configuration the templating reactions share (`TemplateSpec`, `RouteTemplates`), which `drasi-template-common` compiles and renders |
| `drasi-state-store-common` | Storage models shared by the RocksDB and Garnet state stores, and the reading of a partition's owner from its storage key that their inventories use (`storage_keys::owner_of`) |
| `drasi-instance-host` | Hosting DrasiLib instances, including isolation groups in child processes ([README](../../components/instance-host/README.md)) |
