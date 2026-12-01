# SQLite bootstrappers

Independent bootstrap library (ComputationGraph ABI 0.1.0),
implementation/configuration version `1`. It exports no processing component,
dummy service or Source-plugin callback. Configuration is flat camelCase and
uses the same field names (`path`, `tables`, `tableKeys`) as the
[SQLite source](../../sources/sqlite). Every factory declares its
bootstrap output, which the graph checks when the provider's edge binds; see
the [bootstrap provider standard](../BOOTSTRAP-PROVIDER-GUIDE.md).

| Factory | Initialization | Progress binding |
|---|---|---|
| `drasi.sqlite/file-bootstrap` | Independent read-only file snapshot | None |
| `drasi.sqlite/coordinated-bootstrap` | Each subscriber's snapshot, or its catch-up, from a journal source | None; the source's coordinator supplies each subscriber's progress |

```sh
cargo build -p drasi-bootstrap-sqlite --features dynamic-plugin
```

Load `libdrasi_bootstrap_sqlite.dylib` on macOS,
`libdrasi_bootstrap_sqlite.so` on Linux, or
`drasi_bootstrap_sqlite.dll` on Windows. The bootstrap
extension supplies its query-scoped factory. The component-factory list is
intentionally empty; hosts must validate the bootstrap catalogue as well.
Use an ABI 0.1.0 host with bootstrap-only catalogue support; an empty
processing-factory list is not an empty bootstrap catalogue.

## File snapshots

`drasi.sqlite/file-bootstrap` configuration:

```json
{"path": "data/example.db", "tables": ["sensors"]}
```

| Field | Type | Default | Notes |
|---|---|---|---|
| `path` | string, required | — | existing file, opened read-only |
| `tables` | array | `[]` (all) | must equal the served source's selection; an upper bound on what a query's labels select |
| `tableKeys` | array of `{"table", "keyColumns"}` (`key_columns` is accepted as an alias) | `[]` | must equal the served source's keys |
| `maxTables` | integer ≥ 1 | `1024` | |
| `maxBytes` | integer 1..=2147483647 | `16777216` | bounds schema metadata and each row |
| `maxDurationMs` | integer 1..=2147483647 | `300000` | whole snapshot, and the busy timeout |
| `outputCapacity` | integer ≥ 1 | `16` | rows buffered ahead of the query |
| `shutdownTimeoutMs` | integer ≥ 1 | `10000` | worker stop bound |

The previous nested `settings` object (snake_case) and the former `source` and
`stream` fields are rejected.

The provider declares a quiescent completion in its served source's namespace
and its element identities (the selected tables and keys). The served source
comes from the graph relation: the SQLite source whose `bootstrap` input the
provider is connected to, or, as a query's local provider, the single source
the query reads. Its rows use that source's element IDs and output stream. The
graph refuses the edge when the served source declares other identities (a
different table selection, or keys versus rowids), so a snapshot can no longer
silently produce rowid identities beside keyed live updates. Each query reads
only the configured tables whose label (the table name) it declares.

Construction validates configuration only; it does not open the file or start
workers. The factory needs the query's explicit instance/graph scope. It does not
bind a source-progress reader.

The provider opens an existing file read-only, streams one consistent SQLite
read transaction, and uses `drasi-sqlite-common` for the same typed keys and
physical-rowid mapping as live capture. All limits are positive;
`maxBytes` bounds schema metadata and each row independently, while
`outputCapacity` provides backpressure rather than whole-snapshot collection.
Dropping a stream requests cancellation. Awaited stop retains unfinished workers
after timeout/cancellation and fences stale stream generations.

**Keep live writers, including REST clients, quiescent until query startup
finishes.** This ordinary file provider supplies no source watermark or durable
handover state. Use the source's coordinated persistent snapshot when that
stronger initialization/recovery contract is needed; it is not provided by the
file factory.

Rust callers can use `SqliteBootstrapProvider` with the SDK's
`QuiescentBootstrapProvider` interface.

Element IDs preserve SQLite key types and delimiters: BLOB and TEXT keys cannot
collide. Tables without a primary key use an unshadowed physical-rowid alias,
not an application column named `rowid`; shadowing every alias requires explicit
keys. Source capture, this provider and the coordinated snapshot all use
`drasi-sqlite-common`. Invalid schema, null keys, byte limits and worker failures
remain errors, not successful empty snapshots.

Dropping a stream requests cancellation; the query awaits `stop` for actual
cleanup. Cancelled/timed-out cleanup retains the worker. Retired streams cannot
read from, cancel or join a replacement. This provider returns no source
watermark or persisted handover state, and never fabricates a sequence-zero
checkpoint.

The production dependency graph contains no query evaluator, parser, graph
runtime or legacy SDK. The Host publishes this factory as a bootstrap provider
graph node. Connect its `snapshot` output to a source's `bootstrap` input, or to
a query's `bootstrap` input as the local provider of a query that reads one
SQLite source; it needs no `source_progress` dependency. Catalogue discovery, YAML/configuration
round-trips and memory-backed query loading are covered by the Server
integration suite. The independently packaged
[`drasi-source-sqlite`](../../sources/sqlite) can supply live changes
and REST writes to the same graph after file initialization. The two-query
Server example is `drasi-server/examples/native-sqlite.rs`, using its `file` mode.
This does not turn file initialization into coordinated journal ownership:
writers must remain quiescent until both queries finish loading.

A [`drasi.query/indexed`](../../transformers/query/README.md#durable-provider-bootstrap)
query configured with `bootstrap: true`, or the standard
`drasi.standard/middleware` transformer (which accepts only quiescent
providers), can bootstrap from the same provider node connected to its
`bootstrap` input. The consumer drives the provider's real
prepare/stream/complete/stop lifecycle over the bootstrap edge; writers must
remain quiescent until initialization completes.

## Source-paired snapshots

Use `drasi.sqlite/coordinated-bootstrap` with
`drasi.sqlite/replay-transactions`. Set `coordinatedSnapshot: true` in the
source configuration. Paired factories take no configuration (`{}`): the
source owns its path, tables, keys and stream.

The source declares its coordination protocol
(`drasi.sqlite/coordinated-snapshot`) and requires it; the paired factory declares the same protocol. The graph refuses
the provider's edge to any other source, and refuses an unpaired provider on a
coordinated source, when the edge binds. Connected to the source's `bootstrap`
input, the paired provider node uses the coordinator the source created from
its actual factory, immutable settings and port view. Each query snapshots
only the captured tables whose label it declares. The node takes no
`source_progress` binding: the source's coordinator opens each session with
the requesting query's own progress, as the graph found it on the source's
edges. Each query bootstraps through the source's `snapshot` output. The
source and query also keep their normal progress bindings. The actual
progress identity is validated; names, matching paths or independently
rebuilt resources cannot replace it.

The source library owns the coordinator and creates the provider handle. This
bootstrap library checks the typed pairing (source, protocol, query, labels),
then opens that handle; it never reads the source's configuration or plugin
identity. It neither duplicates the engine nor starts a forwarding
worker. Existing bounded snapshot queues, journal positions, query-owned intent
and atomic completion state are reused. Live admission waits for the first
snapshot, which creates the source's journal.

Any number of queries subscribe, each with its own provider session:

- a query that subscribes later gets a snapshot at the journal head, read
  by the running source's own worker (or directly from the file while the
  source is stopped). Writes and live output pause while it reads, for at
  most the source's `maxTransactionDurationMs`;
- a returning query catches up from the journal after its saved position,
  in bounded pages that never hold up the other queries;
- when the journal no longer holds that position, only that query resets
  or fails, as its recovery policy says. A stopped query holds no history
  while others run; while every query is stopped, the source's
  `stoppedHistoryLimitBytes` bounds the journal.

A journal source also re-reads its journal for a returning query that does
not reach this provider, so the graph's bind-time check never refuses a
persistent query of a journal source. There are no separate shared source or
bootstrap kinds.

See the source's [DESIGN.md](../../sources/sqlite/DESIGN.md#subscribers).

Stopped providers may be superseded while an old handle is retained, but the
retired handle cannot affect its replacement. The SDK owns export-instance leases
and validates a replacement before retiring the old export; family construction
does not retire it early. Cancelled or failed cleanup retains actual worker
ownership. Resource retirement is permanent. Incomplete loading
requires explicit recovery; completed or missing state is not silently
repaired.

The source's `initSql` also runs on the snapshot connection, so tables it
creates exist before the snapshot reads them.

See the [source binding](../../sources/sqlite/README.md#host-bindings)
for the replay configuration and the source's
[recovery contract](../../sources/sqlite/DESIGN.md#ordering-checkpoints-and-recovery)
for recovery limits. There is no public DrasiLib SQL API, SQL service across the
ABI, or cold undrained-persistent-pipe reconstruction guarantee.
