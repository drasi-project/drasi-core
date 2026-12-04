# PostgreSQL bootstrap

`drasi-bootstrap-postgres` is a bootstrap-only library. Its factories
use implementation/configuration version `1` through the bootstrap
extension of ComputationGraph ABI `0.1.0`. It does
not register a dummy processing component or start a separate graph or service.

| Factory | Use case | Progress and state |
|---|---|---|
| `drasi.postgres/snapshot` | Standalone read-only table snapshot, including for another live source or a memory query | No replication role, publication, slot, source-progress binding or CDC watermark |
| `drasi.postgres/coordinated-bootstrap` | Each subscriber's initial state, or its catch-up, plus gap-free complete-transaction CDC | The requesting subscriber's progress, supplied by the source's coordinator, and atomic handover state |
| `drasi.postgres/coordinated-changes-bootstrap` | Each subscriber's initial state, or its catch-up, plus gap-free per-row CDC | The same, with change-position watermarks |

Every factory declares its bootstrap output, which the graph checks when the
provider's edge binds; see the
[bootstrap provider standard](../BOOTSTRAP-PROVIDER-GUIDE.md).
The coordinated factories are **paired**: they take no
configuration, and the PostgreSQL source's coordinator opens their
providers from the source's own identity, stream, settings (including its
publication, tables, keys and slot ownership) and current activation
credentials. Each source mode declares its own coordination protocol
(`drasi_postgres_common::capture::coordination`), and the graph refuses a
paired provider on a source that does not declare the same protocol. The
provider implementation (`PostgresSnapshot`) lives in
the source crate (`drasi_source_postgres::bootstrap`). Every
provider reads only the published or configured tables whose label a query
declares.

## Standalone snapshots

Select `drasi.postgres/snapshot` with one flat camelCase object, like the
SQLite and MySQL standalone snapshots: `host` (default `localhost`), `port`
(5432), `database`, `user`, `password` (empty; the only secret, a secret
reference), `sslMode` (`prefer`), optional `tlsCaPem`, `tlsClientCertificatePem` and
secret `tlsClientPrivateKeyPem` (mutual TLS), explicit `tables`,
optional `tableKeys` (`[{"table": "...", "keyColumns": [...]}]`), and positive
`maxTables` (256), `maxProtocolBytes` (16 MiB), `ioTimeoutMs` (30000) and
`maxDurationMs` (300000). The connection, TLS and key options are published
from the same definition as the source's
(`drasi_postgres_common::capture::definition`), so they carry the source's
descriptions, defaults and allowed values; an unknown key at any level
(including the retired nested `settings` object and snake_case names) is
refused. Tables may be schema-qualified; selection,
keys and bounds are validated before connection. The served source and stream
are not configured: the graph relation supplies the source whose `bootstrap`
input the provider is connected to (or the single source a query reads, for a
query-local provider), and the provider declares a quiescent completion in
that source's namespace.

The provider uses a normal PostgreSQL connection, REPEATABLE READ/READ ONLY and
bounded server-cursor fetches. A SELECT-only role works with `wal_level=replica`.
Domain base types, SQL NULL, arrays and the existing compact-JSON-text mapping
reuse the shared PostgreSQL decoder. Primary/configured keys use the same stable
identities as CDC. Keyless tables are still readable: their rows receive
distinct snapshot-local UUID identities with a warning, not a fabricated stable
key or replay guarantee.

No WAL position is invented for a non-PostgreSQL live source. The caller must
order initial loading before unrelated live writes; standalone SELECT does not
establish gap-free PostgreSQL CDC handover. Dropping a stream closes its owned
read-only transaction. Await `stop()` before another snapshot; cancelled cleanup
retains ownership. Missing tables, decoding errors, expired bounds and incomplete
streams fail rather than returning an empty successful snapshot.

## Managed coordinated snapshots

The factory takes no configuration. It pairs with a
[transaction source](../../sources/postgres/CONFIGURATION.md) configured with
`coordinatedSnapshot: true`, which requires the pairing. Coordinated snapshots
require managed slot ownership: the slot prefix is derived from the graph and
the source's own identity (the source whose coordinator opened the provider,
never a configured name), and erasing removal of the source drops every slot
with that prefix, including an abandoned unfinished snapshot slot. In a graph,
the Host publishes the factory as a bootstrap provider node connected to the
source's `bootstrap` input and opens each query's provider from the source's
coordinator. Outside a graph, create the coordinator from the source factory
and open the provider through it:

```rust,ignore
let coordinator = source_factory.create_source_bootstrap(
    source_id.clone(),
    source_configuration.clone(),
    scope.clone(),
    PluginSourceBootstrapProgress::Single(source_port_view.clone()),
)?;
let snapshot = bootstrap_plugin.bootstrap_factories()[0].create_paired_subscriber_provider(
    query_id,
    serde_json::json!({}),
    scope,
    query_progress.clone(),
    coordinator.clone(),
    None, // or the query's labels
)?;
```

The coordinator holds the source's port view; each provider is bound to its
own query's progress. Factory construction is configuration-only. Credentials
in a persisted recipe belong in a secret configuration reference, not in
literal topology fields. Host-side ownership checks compare the actual query
progress, not names or paths.

## Snapshot and WAL boundary

This mode requires PostgreSQL 15+.
The first snapshot of a source persists initialization intent in its query's
atomic storage before creating the source's main slot (UUID-suffixed and
persistent). Every later snapshot, of another subscriber or of a reset one,
exports from a **temporary** slot while the source keeps streaming, and hands
over the main slot at that temporary slot's consistent point, which is exact:
it never waits for the source to stop, and every subscriber's positions name
the one slot. The provider exports a PostgreSQL snapshot, imports it on a
directly owned second connection, and reads bounded cursor rows while the slot
retains concurrent WAL. Shared decoding and key mapping make initial and live
rows identical. A memory subscriber keeps no handover state; it reads from a
temporary slot each time it starts (if it is a source's first subscriber, its
snapshot creates the main slot, which the source owns and erasing removal
drops).

Only successful stream exhaustion yields completed ownership state and a
watermark. The host commits these with the query's initial state and completed
marker. The watermark carries the managed slot identity, real binding and
snapshot LSN; later source positions retain that identity. No speculative
checkpoint, fabricated transaction or cross-library Rust pointer is used.

Healthy restart reuses the completed snapshot and slot. Interrupted initialization
fails under strict recovery. Explicit `AutoReset` can replace only the unfinished
slot named in that query's retained ownership record; a reset subscriber whose
snapshot completed takes a new snapshot from a temporary slot and replaces no
slot. Existing external slots are never adopted or deleted. Changed bindings and
missing ownership state fail rather than silently resnapshotting.

## Catch-up of a returning subscriber

A persistent subscriber that returns behind the running source (it was
stopped, failed, or recovers after a crash) asks for the changes after its
saved position. The paired providers answer from a temporary copy of the
source's main slot (`pg_copy_logical_replication_slot`), in their own
replication session, so the live stream and the other subscribers are not
delayed:

- The copy decodes only commits after its confirmed position. When the main
  slot has already confirmed past the subscriber's position, the history is
  gone: only that subscriber resets (`AutoReset`) or fails (`Strict`). A
  stopped subscriber does not hold the slot, so this happens once its running
  siblings have moved on.
- The read uses the source's decoder, publication and limits and stops at the
  source's furthest emission when the session started. The subscriber's
  input was switched on before then, so every later change reaches it live.
  Its replayed rows are numbered between its saved number and the source's
  own number for that position, which its last record carries, so no number
  repeats or goes back.
- Before the source has started, the read stops where the source will
  resume (its port view's oldest position) and numbers below the view's
  reserved floor.
- The temporary copy ends with the session. Copying needs the `REPLICATION`
  attribute the source already uses.
- A source without `coordinatedSnapshot` pairs the same provider without
  requiring it: it copies the source's own slot (managed, or the configured
  one) to catch a returning subscriber up, and starts a new subscriber with
  the live stream, without a snapshot.
- Every source configuration declares this catch-up, and the source never
  re-reads its stream for a returning subscriber. A persistent subscriber
  must therefore bootstrap through this provider on the source's `bootstrap`
  input; the graph refuses one that cannot reach it when its edge binds
  (`CatchUpUnavailable`).

Pre-migration completed positions without the managed-slot ownership field are
not silently upgraded. They fail explicitly; this is not a state-transparent
rollout onto an existing installation. Preserve its slot and durable data until
an explicit transition is selected, rather than deleting state to force startup.

The source uses `coordinatedSnapshot: true`. On its first start it waits for
the first completed snapshot's position; later starts resume at once from its
port view. It verifies the position's binding against PostgreSQL before
starting replication or sending feedback.

For queries of `drasi.postgres/changes`, select `drasi.postgres/coordinated-changes-bootstrap`
with `drasi.postgres/changes` and `persistent=true`. The initial row-sequence
watermark is zero with the **real exported snapshot LSN in its position**;
subsequent change positions preserve that slot and carry their offset/count.
This is cursor-bearing initialization, not a sequence-zero checkpoint fabricated
for a cursorless snapshot. Row and transaction handover state reject each other's
formats rather than reinterpreting retained data.

Snapshot connections use the same verified TLS policy and I/O/frame bounds as
replication. Initial row timestamps use PostgreSQL's clock sampled before the
snapshot boundary, not the host clock; clock skew cannot make the immediately
following WAL updates/deletes appear older than those rows.
Dropping a snapshot closes its owned read-only transaction; the host
must await provider cleanup before reuse. Supported publications contain complete
insert/update/delete changes for ordinary non-partitioned tables. Row/column
filters, inheritance and partition-root remapping reject explicitly.

```sh
cargo build -p drasi-bootstrap-postgres --features dynamic-plugin
make build-test-plugins
cargo test -p drasi-source-postgres --test live_transactions
```

The standalone factory supplies an independent read-only use case.
