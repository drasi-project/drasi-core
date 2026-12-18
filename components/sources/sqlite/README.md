# SQLite source

`drasi-source-sqlite` is a ComputationGraph source (ABI
0.1.0) that owns a SQLite connection. Writes arrive through its REST API (or a
Rust `SqliteHandle` when the crate is linked), run under an authorizer and are
captured in the same transaction. Three factories, each at implementation and
configuration version `1`:

| Factory | Output | Recovery |
|---|---|---|
| `drasi.source/sqlite-changes` | Graph changes per commit | Volatile |
| `drasi.source/sqlite-transactions` | Complete source transactions | Volatile |
| `drasi.source/sqlite-replay-transactions` | Complete transactions from a source-owned journal | Any number of subscribers; process restart |

```sh
cargo build -p drasi-source-sqlite --features dynamic-plugin
```

- **[DESIGN.md](DESIGN.md)**: modes, journal tables and their ownership,
  authorizer, `initSql` and `/api/sql`, pause, two-phase stop, erase,
  management, REST security, WAL mode, the DDL restriction and external
  changes.
- **[CONFIGURATION.md](CONFIGURATION.md)**: every field with defaults, ranges,
  secrets and update boundaries; REST routes and status codes; examples;
  erase; operations runbook.

Minimal configuration:

```json
{"stream": "sqlite/out", "path": "data/app.db", "tables": ["items"], "restApi": true}
```

`stream` is derived: a graph definition leaves it out and DrasiLib fills
it with the `out` port's stream; a host building the configuration by hand
supplies it, as here.

The REST listener is off by default and binds loopback; a non-loopback
address needs `authToken` (a secret) or `allowUnauthenticated: true`.

## Host bindings

`PluginLibrary::from_definition(drasi_source_sqlite::plugin()?)` and
the built dynamic library expose the same three factories; match them by
implementation identity. `changes` and `transactions` take no progress
resource. `replay-transactions` reads its own port view, which the graph keeps
from its subscribers' saved progress; its optional `source_progress` slot names
the durable IndexBackend resource that keeps the view.
Construction validates configuration only: it opens no database and starts no
worker.

For coordinated initialization set `coordinatedSnapshot: true` and add one
paired bootstrap provider node
from [`drasi-bootstrap-provider-sqlite`](../../bootstrap-providers/sqlite)
(`drasi.bootstrap-provider/sqlite-coordinated`), and connect its `snapshot` output to
the source's `bootstrap` input. The paired factory takes no configuration
(`{}`) and no `source_progress` binding. The source creates its own
coordinator from its port view; there is no coordinator resource to declare.
Connect the source's `snapshot` output to each query's `bootstrap` input; the
source relays each query's session from the provider, with that query's own
progress, and adds its handover boundary. See the
[Host contracts](../../host-sdk/README.md#source-bootstrap-coordination).
For memory-backed queries, `drasi.bootstrap-provider/sqlite-snapshot` reads the file
directly; keep writers quiescent until the queries finish loading.

## Subscribers

A journal source serves any number of subscribers. Queries subscribe, stop,
return and unsubscribe while the source runs; none of these restarts the
source or changes what the other subscribers receive.

- **Late snapshot.** With `coordinatedSnapshot`, a query that subscribes
  while the source runs gets a snapshot at the journal head, read on the
  source's own connection. Writes and live output pause while it reads, for
  at most `maxTransactionDurationMs`.
- **Catch-up.** A returning persistent query reads the journal records after
  its saved position. While the source runs, its paired provider reads them
  through the source's worker, a page at a time, between the worker's other
  work. Without `coordinatedSnapshot` the source re-reads its journal from the
  query's position instead, and every other pipe drops what it already
  delivered.
- **Stopped subscribers.** A stopped query holds no journal history while
  others run. While every subscriber is stopped, the journal keeps at most
  `stoppedHistoryLimitBytes`. A query that returns behind the retired history
  takes a new snapshot (AutoReset) or fails (Strict), alone.
- **Binding.** Every journal mode re-reads, and coordinated ones also catch
  up, so the graph's bind-time check never refuses a persistent query of a
  journal source. The volatile factories keep no port view, so the check
  does not apply to them.

See [DESIGN.md](DESIGN.md#subscribers).

`DrasiLib::get_source_schema_by_name` (or `_by_id`) and `graph_schema` read the captured table
schema through the source's schema reader while it runs.

## Qualification

```sh
make test-sqlite-plugins
# or, without rebuilding every test plugin:
cargo build --locked --lib -p drasi-source-sqlite --features drasi-source-sqlite/dynamic-plugin
cargo build --locked --lib -p drasi-bootstrap-provider-sqlite --features drasi-bootstrap-provider-sqlite/dynamic-plugin
# copy both libraries into <target>/debug/plugins, then:
cargo test --locked -p drasi-source-sqlite --lib
cargo test --locked -p drasi-host-sdk --test sqlite_components -- --test-threads=1
```

The crate tests run the SDK conformance kit (lifecycle, pause gating,
cancelled start, erase twice, configuration round trip, assess matrix, in-place
and restart apply) on both Tokio flavours, plus the stop-deadlock scenario,
Drain timeout and Abort, pause of REST and handle writes, `initSql`,
`/api/sql` authentication and authorizer, REST limits and paging, and token
rotation. The Host suite runs the static definition and the built library on
both flavours, including persistent replay, erase twice and reuse of the file,
and security, pause and in-memory checks through the loaded library.
