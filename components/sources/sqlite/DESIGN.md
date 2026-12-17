# SQLite source: design

`drasi-source-sqlite` is a ComputationGraph source (ABI
0.1.0) that owns one SQLite connection. Every write that reaches the database
through the source (its REST API, or a Rust `SqliteHandle` when the crate is
linked) runs on that connection, under an authorizer, and is captured by
SQLite's pre-update hook inside the same transaction. A committed transaction
becomes one output envelope; a rolled-back one produces nothing.

The engine (worker, capture, journal, snapshots, REST routes) lives in
`drasi-sqlite-common` (feature `rest`). This crate adds the
three factories, the flat configuration, lifecycle, management, the hardened
REST listener and the source/bootstrap coordinator.

The source is not a change-data-capture reader for a database that other
processes write: writes made by another connection are never captured (see
[External changes](#external-changes-and-ddl)).

## Modes

| Factory | Output port schema | Journal | Progress binding | Recovery |
|---|---|---|---|---|
| `drasi.source/sqlite-changes` | `GraphChangeCodec` | none | none | volatile |
| `drasi.source/sqlite-transactions` | `SourceTransactionCodec` | none | none | volatile, atomic per transaction |
| `drasi.source/sqlite-replay-transactions` | `SourceTransactionCodec` | owned | any number of subscribers; its port view (`source_progress`) | process restart |

All factories use implementation and configuration version `1`. The output
port is `out`.

The description is declared: outputs carry only source replay progress.
The journal factory reads its own port view, and requires `persistence` of
the storage bound to `source_progress`, so the graph refuses wiring it to
volatile or undeclared storage (an `Incompatible` binding failure on the
source node) before the database is opened; the source does not check
durability itself. It provides `persistence` and `restartableOutput` on `out`,
and its journal is bound to its ID, so it requires `stableComponentIds`; with
`coordinatedSnapshot` it starts after its subscribers (`startsAfterSubscribers`). The
volatile factories keep no progress and claim nothing. Configuration fields are
marked by what a change means (`x-drasi-change`): `path`, `tables`,
`tableKeys` and `coordinatedSnapshot` are `state`, `authTokenSecondary` is
`live`, and every other field is `runtime`.

- **changes** emits each committed transaction's row changes as one graph
  change envelope. Nothing is retained: output not taken by the host before
  Stop is lost (and reported, see [Stop](#stop)).
- **transactions** emits complete source transactions for a
  transaction-enabled query. Also volatile.
- **replay-transactions** appends each committed transaction to a journal in
  the same database file, in the same SQLite transaction as the user's write.
  The worker replays the journal from its port view's position and retires
  records once every running subscriber has handled them. A Stop loses
  nothing.

### Journal tables and ownership

The journal factory owns three tables in the user's database file:

| Table | Content |
|---|---|
| `__drasi_journal_state_v1` | binding (source, stream, graph, owner, tables, keys), journal epoch, head, retired position, retained bytes, capture identity |
| `__drasi_journal_outbox_v1` | retained transactions (sequence, timestamp, payload) |
| `__drasi_journal_bootstrap_v1` | coordinated mode: the snapshot epoch |

They are created in one transaction on first start. The binding records the
source component ID, so a journal created by one source is never adopted by
another, and a start with a different stream, owner, table selection or keys
fails. The authorizer denies every application statement that names a
`__drasi_` object; REST never lists them; `initSql` may not touch them.

A file holds at most one journal. A non-journal factory refuses to start on a
file that has a journal ("SQLite cannot disable replay on a
journal-owned database"); remove the journal source with erase first.

Replay modes open the file with `journal_mode=DELETE`,
`locking_mode=EXCLUSIVE` and `synchronous=FULL`. The exclusive lock means no
other process can read or write the file while the source runs. The claimed
durability is process restart, not power loss on every file system.

### Element identity

Shared with the bootstrap providers through `drasi-sqlite-common`:

- configured or primary keys: `sqlite:v1:` + table + a sorted map of key
  column to typed value;
- otherwise the physical rowid: `sqlite:rowid:v1:` + table + rowid, using a
  rowid alias that no user column shadows.

Labels are the table name; properties are every column (BLOBs as base64). An
update that changes the key emits a delete of the old identity and an insert
of the new one in the same transaction.

## Architecture

```
REST listener ──┐                       ┌─► output channel ─► next()
(network-common │  bounded command lane │
 serve + auth)  ├─► database worker ────┤
Rust handle ────┘  (one connection,     └─► journal (replay modes)
                    authorizer, hooks)
```

- **Database worker**: one blocking thread (`spawn_owned_blocking_worker`)
  owns the connection. It takes commands from a bounded lane
  (`commandCapacity`): schema reads, key lookups, read-only queries and
  transaction scopes. A transaction scope has its own command lane, so a
  caller's statements run in order inside `BEGIN IMMEDIATE … COMMIT`.
- **Capture**: the pre-update hook converts each row change of a selected
  table into a `SourceChange`, bounded by `maxTransactionChanges` and
  `maxTransactionBytes`. The commit hook vetoes a commit whose capture failed,
  so a write is never committed without its output (or journal record).
- **Output**: at most one committed envelope is held by the worker beyond the
  output channel (`outputCapacity`). While it is held, new writes wait; this
  is the source's backpressure.
- **REST listener**: the shared routes from `drasi-sqlite-common::rest_api`,
  served by `drasi-network-common`'s listener (connection limit,
  10 s header-read deadline, optional TLS, graceful drain) with bearer
  authentication from the same crate's `Authenticator`.

### Authorizer

Application statements (REST, `/api/sql`, Rust handle) run under an
authorizer that allows reads, DML and DDL on non-reserved tables and schema
objects, and denies:

- virtual tables;
- every `PRAGMA`;
- `BEGIN`/`COMMIT`/`ROLLBACK` (the source owns transaction boundaries);
  `SAVEPOINT` is allowed only inside a scope and is tracked by capture;
- `ATTACH`/`DETACH`, temporary tables, indexes, triggers and views;
- `load_extension`;
- any statement naming a `__drasi_` object.

### Capture identity and schema evolution

The source binds only what element identity needs, as PostgreSQL's binding
covers only key columns: for each captured table, the columns
its element IDs are derived from (configured keys, the primary key, or the
rowid). Every commit that changed the schema is checked against it:

- **Allowed** (identity extended): new tables, `ALTER TABLE … ADD COLUMN`,
  dropping or renaming a non-key column, indexes, views and triggers, and
  any DDL on a table the source does not capture. Capture re-reads the
  schema when `schema_version` changes, so later changes carry the new
  columns. Run a column change in its own transaction: a write in the same
  transaction as the `ALTER` is refused.
- **Refused** (identity broken): dropping or renaming a captured table, or
  changing its key columns, would orphan the element IDs queries hold. Through
  the source the transaction rolls back with `SourceFailure::SchemaChanged`
  and the source keeps running.

In journal modes the capture identity is recorded in the state table and
updated in the same transaction as the DDL. DDL applied with another tool
while the source is stopped is checked the same way at the next start: an
extension is recorded and replay continues, a broken identity fails start
with `SourceFailure::SchemaChanged`. Volatile modes check DDL through the
source the same way.

### `initSql`

`initSql` is a script run on every connection the source opens (the live
worker and coordinated snapshot workers), after limits are applied and
before the authorizer and capture hooks are installed. It may create tables,
indexes, views and triggers and set pragmas. A guard authorizer still denies
`__drasi_` objects, `ATTACH`/`DETACH` and `load_extension`. Its changes are
not captured. It must leave no transaction open.

It makes an in-memory source usable through a loaded library, where no Rust
handle exists. For a file database make it idempotent (`CREATE TABLE IF NOT
EXISTS`); in journal modes it must not add rows after the first start, and
any schema change it makes must keep the capture identity (see above).

### `/api/sql`

Disabled by default. When `sqlApi: true` (which requires `restApi` and an
`authToken`), `POST /api/sql` accepts either

```json
{"execute": [{"sql": "INSERT INTO t VALUES(?, ?)", "params": [1, "a"]}, …]}
{"query": {"sql": "SELECT * FROM t WHERE id = ?", "params": [1]}}
```

`execute` runs every statement in one transaction and returns
`{"rowsAffected": [..]}`; `query` runs one read-only statement and returns
`{"rows": [..]}`. Both go through the worker and the authorizer, so they are
captured exactly like REST writes. SQL errors return 400 with the message.

### In-memory sources

A source without `path` opens a private in-memory database that lives only
while the worker runs: each start begins empty. The factories refuse an
in-memory configuration unless it has `initSql` or `sqlApi`, because a loaded
plugin would otherwise have no way to create tables. The Host rejects a
literal `path: null` as a type error before the plugin sees it; omit the
field instead. A Rust caller that constructs `SqliteSource::new` directly may
use an in-memory database without either, since it can create tables through
`handle()`.

## Ordering, checkpoints and recovery

Output follows commit order on the single connection. Volatile modes number
envelopes with a transport sequence starting after the owner's last observed
sequence. Journal modes identify each transaction by `(epoch, sequence)`
(JSON, version 1); each subscriber's committed checkpoint carries that
position.
The journal mode declares an ordering rule (`position_policy`) over these
positions, within one journal epoch, which DrasiLib gives to each subscriber
when its edge is installed.
On start the worker validates the binding, the recorded capture identity, the journal
accounting and the port view's position, then replays from it. Feedback
from the port view (the oldest position its running subscribers saved)
retires handled records, but never a record the live replay has not sent
yet or one a running catch-up still reads. A stopped subscriber is not in
the view, so it holds no history. The journal is bounded by
`maxJournalTransactions` and `maxJournalBytes`; while a subscriber runs,
writes fail while it is full.

While every subscriber is stopped (the view sets `history_unheld`), the
journal keeps history only up to its limit and never fails a write because
of it:

- it keeps at most `stoppedHistoryLimitBytes` of transactions (by default up
  to `maxJournalBytes`) and retires the oldest beyond it;
- a full journal retires its oldest transactions in the write's own SQLite
  transaction instead of refusing the write.

Only records the live replay has sent and no catch-up still reads are
retired. The journal's retired position records the loss, and the source logs
it: a returning subscriber whose position is before it gets `ResetRequired`
from its catch-up, so only it takes a new snapshot (AutoReset) or fails
(Strict), and a source started again resumes after it.

### Subscribers

Coordinated initialization (`coordinatedSnapshot: true`) pairs the source with
`drasi.bootstrap-provider/sqlite-coordinated` through the source's
`PluginSourceBootstrapCoordinator`, which serves any number of subscribers,
each through its own provider session. The coordinator holds the validated
configuration of its source; a source whose request differs from its
coordinator's is refused.

- **First snapshot.** The first subscriber's snapshot creates the journal
  (its epoch) before the live worker admits writes; the source waits for it
  only on its first start.
- **Later snapshots.** A subscriber that subscribes later gets a snapshot at
  the journal head, whose position is its handover. While the source runs,
  the live worker reads the tables on its own connection; otherwise a
  snapshot worker reads the file directly and the source's start waits for
  it.
- **Catch-up.** The coordinator declares catch-up (`BootstrapCoordination`
  `catch_up: true`). A returning subscriber's provider reads the journal
  records after its saved position, up to the head when the catch-up began,
  as replay records, and hands over at that head. The live replay never
  moves. While the source runs, the records are read through the worker's
  subscriber lane, one bounded page (32 records) per request, between the
  worker's other work; otherwise directly from the file.
- **History gone.** When the journal no longer holds every record after the
  subscriber's position (another epoch, or retired because the active
  subscribers confirmed past it), the provider answers `ResetRequired`: only
  that subscriber resets (AutoReset, then a new snapshot) or fails (Strict).
- **Restart.** The source starts from the later of its port view's position
  and the oldest retained record. A subscriber behind that catches up or
  resets on its own; it never stops the source or its siblings.
- **Re-read.** Every journal mode, with or without `coordinatedSnapshot`,
  also declares `rereads` and the `reread_check` capability. A returning
  subscriber without a paired provider asks the check first: the worker
  publishes the journal's epoch and retired position (`JournalBounds`), and a
  position in another epoch or before the retired one answers `false`, so
  only that subscriber resets or fails. Until the worker publishes them (the
  source is starting), the check reads the journal state from the file
  directly, waiting only while the starting worker holds the file's lock,
  up to `shutdownTimeoutMs`. When the
  graph pins the view back (`reread_generation` increases), the worker
  rewinds its send position to the view's confirmed position and sends the
  retained records again; each edge drops what it already delivered by the
  ordering rule.
- **Binding.** Because every journal mode re-reads, the graph's bind-time
  check (`CatchUpUnavailable`) never refuses a persistent subscriber of a
  journal source, with or without the paired provider. The volatile factories
  keep no port view, so the check does not apply to them.
- **No shared kinds.** Every factory serves any number of subscribers; there
  are no separate shared source or bootstrap kinds.

The exclusive file lock (see above) is why subscriber reads go through the
live worker: no second connection can read the file while the source runs.
Catch-up pages are interleaved with live work, so a catch-up never delays
the other subscribers. A later snapshot is one read transaction on the
worker's connection: while it reads, writes wait (they cannot commit, so no
new changes exist) and journaled changes not yet sent wait. That pause is
bounded by `maxTransactionDurationMs` (the snapshot's deadline) and by how
fast the subscriber consumes the snapshot.

## Lifecycle

| Hook | Behaviour |
|---|---|
| `initialize` | Checks that a database file's directory exists (parsing validated the configuration). Opens nothing. |
| `start` | Refused while an earlier activation is owned. Honours cancellation and the deadline across progress readiness, opening the database, `initSql`, journal validation and binding the listener. A failed or cancelled start signals every spawned worker to exit; Stop joins them. A pre-cancelled start does nothing. After success the source reports `ready` through its `ControlSender`. |
| `pause` | See [Pause](#pause). |
| `resume` | Reopens writes, journal replay and output. |
| `stop` | See [Stop](#stop). |
| `dispose` | The SDK disposes only a stopped source. See [Erase](#erase). |

### Pause

Pause gates the source's independent work:

1. REST refuses every write (`POST`, `PUT`, `DELETE`, `/api/sql`) with `503`
   and `Retry-After: 1` from the moment Pause is requested.
2. The worker parks at its next transaction boundary: an open transaction
   finishes first, then the worker acknowledges. Pause returns when it does,
   within the deadline.
3. While paused the worker refuses transaction commands with the typed
   `SqlitePaused` error (handle writes; REST maps it to 503), stops journal
   replay and holds any committed envelope instead of emitting it. Reads
   (`GET` routes, `query`) are still answered, and subscriber feedback still
   retires journal records, so memory stays bounded.

A cancelled or expired Pause reopens admission and leaves the source running
as before. Resume clears the request; the worker resumes output at once.

### Stop

Stop runs in two phases so that no accepted request can wait on a worker that
is itself waiting for output:

1. REST stops accepting requests and the worker starts *draining*: it keeps
   serving requests already accepted, but never waits for output. A held
   envelope is delivered if the channel has room, otherwise dropped
   (volatile) or left in the journal (replay modes).
2. When REST has drained, the worker refuses queued commands with
   `SqliteStopping`, rolls back anything open and exits.

`Drain` waits for in-flight HTTP requests and lets an open Rust-handle
transaction finish; `Abort` cancels the listener (dropping connections) and
rolls back at once. Both honour the deadline (or `shutdownTimeoutMs` when the
host supplies none). On expiry Stop returns a retryable error and keeps every
unfinished worker owned; a later Stop completes the join, and Start is refused
until then. Committed volatile transactions that could not be delivered are
counted and logged as a warning; journal modes never lose output. An earlier
worker or listener failure was already reported through `next()`; Stop after
it succeeds.

### Erase

`dispose` with `StateIntent::Erase`:

- the journal factory drops `__drasi_journal_{outbox,bootstrap,state}_v1`
  in one `BEGIN IMMEDIATE` transaction on a `spawn_blocking` thread. User
  tables are never touched; the database file is never deleted;
- a missing file, a file without a journal, or a journal whose binding names
  another source is success (nothing this source owns is there);
- a locked database (`SQLITE_BUSY` after the busy timeout) fails retryably
  and changes nothing, so the host's retry repeats safely;
- volatile factories own no external state: erase is a documented no-op.

Every factory declares `erases_owned_state`. Erase does not touch rows the
source wrote into user tables; those are the application's data.

## Management

Updates are planned from the fingerprints the schema's
[change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)
give: a `live` field is applied where the live object takes it, a
`runtime` field restarts or recreates the source keeping its state, and a
`state` field recreates it as a new source is. `PluginManagement::assess` may
only lower the boundary within that class, and `apply` checks it again.
`PluginManagement::assess` is pure: it parses the current and proposed
configuration and classifies each changed field by the weakest safe boundary;
the strongest wins.

| Boundary | Fields |
|---|---|
| InPlace (Pause) | `authToken`, `authTokenSecondary` (token rotation; the listener reads the token store per request) |
| Restart (Stop) | `maxTransactionDurationMs`, `maxSqlBytes`, `commandCapacity`, `outputCapacity`, `shutdownTimeoutMs`, `walMode`, `initSql`, `restApi`, `restHost`, `restPort`, `allowUnauthenticated`, `tlsCertificatePem`, `tlsPrivateKeyPem`, `tlsClientCaPem`, `maxRequestBytes`, `requestTimeoutMs`, `maxConnections`, `pageSize`, `sqlApi`; adding or removing `authToken`; `maxTransactionChanges` and `maxTransactionBytes` (journal factories: increase only); `maxJournalTransactions`, `maxJournalBytes` (increase only), `stoppedHistoryLimitBytes` |
| Recreate | `stream`, `path`, `tables`, `tableKeys`, `coordinatedSnapshot` (state fields); decreasing a journal limit; any change to a coordinated source |

A state change builds the source again as a new one is; its journal is not
rebuilt, so for a journal factory remove it (with erase) and add a new source
instead. Journal limits may only grow so a retained record always stays
replayable. A coordinated source must match its coordinator exactly.

`apply` refuses (leaving the object unchanged) when the request's current
configuration differs from the object's, when the re-assessed plan differs,
or when the proposal does not validate. An in-place apply requires a
completed Pause; a restart apply requires a stopped source.
`configuration()` returns the flat configuration the object runs with,
defaults filled, including after an update. It includes secrets: it is the
persistence hook.

## Security

- The REST listener is off by default and binds `127.0.0.1` by default.
  `restHost` must be a literal IP address; a non-loopback address requires
  `authToken` or an explicit `allowUnauthenticated: true` (for deployments
  behind an authenticating proxy).
- With a token, every route except `/health` requires
  `Authorization: Bearer <token>` (constant-time comparison; two tokens allow
  rotation). Failures return 401 with `WWW-Authenticate: Bearer` and are logged
  at debug level.
- Bodies above `maxRequestBytes` get 413; a request running longer than
  `requestTimeoutMs` gets 504 (a write whose commit was already submitted may
  still complete); connections above `maxConnections` are closed; a client
  that does not send its headers within 10 s is disconnected.
- Refusals follow the shared ingress refusals (`drasi_network_common::ingress`)
  without depending on that crate: every 503 (paused or stopping) carries
  `Retry-After: 1`, and refusals name their reason in `{"error": …}`. One
  difference is deliberate: an expired request deadline is 504, not the
  shared 503 with `Retry-After`, because the write may already be committed,
  so retrying it unchanged is not safe.
- `GET /api/tables/{table}` is paged (`?limit=&offset=`, at most `pageSize`,
  ordered by the table key; `X-Next-Offset` names the next page), so a table
  larger than the read bound is still listable.
- Optional TLS (`tlsCertificatePem`, `tlsPrivateKeyPem`) and mutual TLS
  (`tlsClientCaPem`).
- `authToken`, `authTokenSecondary` and `tlsPrivateKeyPem` are top-level
  secrets; `Debug` output redacts them and summarises `initSql` by length.
- `/api/sql` exists only when enabled and never without a token. All SQL runs
  under the authorizer.

## External changes and DDL

Only writes on the source's own connection are captured. Do not write the
database from another process while the source runs; in journal modes the
exclusive lock prevents it. If the file is changed externally between runs:

- rows changed externally are not emitted, and the queries diverge from the
  table until they are re-initialized;
- DDL is checked against the capture identity at the next start in journal
  modes: additive changes are recorded and replay continues; dropping a
  captured table or changing its key columns fails with
  `SourceFailure::SchemaChanged`. Remove the source with erase and add it
  again (with `coordinatedSnapshot` if the tables have rows);
- in volatile modes the worker re-reads the schema per transaction, so added
  columns appear in later changes; a dropped key column fails capture of that
  table's writes.

DDL through the source is checked at commit as described in
[Capture identity](#capture-identity-and-schema-evolution).

## WAL mode

`walMode: true` sets `journal_mode=WAL` on a file database without a journal,
so other processes can read the file while the source writes (they still must
not write it). Start fails if SQLite cannot enable WAL. Journal factories
refuse `walMode`: they keep `DELETE` mode with an exclusive lock.

## Failure model

| Failure | Behaviour |
|---|---|
| Invalid configuration | Refused at construction (`from_value`), with the field named. |
| Database open, `initSql`, journal or capture identity check fails | Start fails; workers are signalled to exit; Stop joins. A broken capture identity is `SourceFailure::SchemaChanged`. |
| A selected table cannot be captured, or its configured key is missing | Typed `SourceFailure`: a virtual or generated-column table, a table shadowing every rowid alias, or a schema over its limits is `Unsupported`; a table whose columns or configured key no longer match is `SchemaChanged`. |
| The journal no longer retains a subscriber's position, or the journal belongs to another binding | Typed `SourceFailure::PositionUnavailable` (record purged, unknown cursor version, missing journal for a saved cursor) or `SchemaChanged` (different source, stream, table selection or initialization mode); foreign journal tables or existing rows without a coordinated snapshot are `Unsupported`. |
| DDL through the source breaks the capture identity | That transaction rolls back with `SourceFailure::SchemaChanged`; the source keeps running. |
| REST bind fails | Start fails. |
| Listener or worker ends after start | Reported once through `next()`; the source withdraws readiness (`ControlSender::not_ready`). Stop, then start again. |
| Commit outcome uncertain | The worker stops (fenced) rather than guess; the failure surfaces through `next()`. |
| A write exceeds a limit | That transaction rolls back; the caller gets an error; the source keeps running. |
| Journal full | While a subscriber runs, writes fail until it handles retained records; while every subscriber is stopped, a coordinated journal retires its oldest records instead. |
| Stop deadline expires | Retryable error; workers stay owned. |
| Erase while locked | Retryable error; nothing dropped. |

## Observability

Logs go through the `log` facade; a dynamically loaded library forwards them
to the host's logger through the SDK's logging bridge.
Per-request REST rejections log at debug level. Readiness is reported through
the `ControlSender`: `ready` after a successful start, `not_ready` when the
worker or listener fails. The SDK has no metric facility yet, so counters
(commits, rollbacks, journal depth, REST requests) are not exported.

## Rust embedding

A host that links the crate can construct a volatile source with
`SqliteSource::new` from a `SqliteConfig` (journal sources are built by the
factory, which binds their progress), call
`handle()` for SQL (writes captured, refused while paused) and
`with_rest_api` for an unauthenticated loopback listener. `bound_rest_address`
returns the bound address (useful with port 0). These are not available
through a loaded library.

## Known limitations

- No capture of writes made outside the source's connection.
- No metrics export (no SDK facility).
- No rate limiting on the REST listener.
- `path: null` is refused by the Host's type check, not with the plugin's
  in-memory message; omit `path` instead.
- Cold reconstruction with undrained persistent input-pipe frames is not a
  qualified guarantee.
