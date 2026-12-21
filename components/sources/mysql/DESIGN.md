# MySQL source: design

`drasi-source-mysql` streams MySQL row-based binary logs into a
ComputationGraph. It is a plugin (ABI 0.1) with four factories, each at
implementation and configuration version `1`. The replication engine lives in
`drasi-mysql-common`: the owned MySQL protocol and
authentication (`mysql_native_password`, `caching_sha2_password`), TLS
(rustls with the ring provider, including client certificates), the catalog reader, the binlog
decoder, key and value mapping, bounded transaction assembly, the cursor
binding, the DDL policy and the worker. The MySQL bootstrap providers
and the in-process wrapper in `drasi-source-mysql` use the same engine. None
depends on `drasi-lib`, and the stored-procedure reaction (`storedproc`
feature) uses the same owned protocol; no `mysql_async` client is compiled.

Field reference, prerequisites and runbook: [CONFIGURATION.md](CONFIGURATION.md).

## Modes

| Factory | Emits | Progress | Guarantee |
|---|---|---|---|
| `drasi.source/mysql-changes` | One `GraphChangeCodec` envelope per row change | None | Live changes from `startFrom`; no recovery claim |
| `drasi.source/mysql-untracked-transactions` | One `SourceTransactionCodec` envelope per transaction | None | Whole transactions; no recovery claim |
| `drasi.source/mysql-transactions` | Whole transactions | Any number of subscribers; its port view (`source_progress`) | Whole commits; replay from the confirmed cursor |
| `drasi.source/mysql-positional-changes` | Rows keyed by `@N` column offsets | None | MySQL 5.7 / limited row metadata profile |

Factory identity selects the contract. The mode field `retention` is
accepted only by `transactions`; every other field is the shared flat
configuration also used by the bootstrap providers.

### Declared description

Outputs carry only source replay progress (`untracked` identity, no replay
of their own). `transactions` reads its own port view, which the graph keeps
from its subscribers' saved progress; the declared dependency
`source_progress` names the storage that keeps it. It requires
`persistence` of that storage, so the graph refuses wiring it to volatile (or
undeclared) storage as an `Incompatible` binding failure on the source node,
before the source starts, and provides `persistence` and `restartableOutput`
on `out`. With `startFrom: snapshot` it requires its paired provider and
starts after its subscribers (`startsAfterSubscribers`). The untracked factories
(`changes`, `untracked-transactions`, `positional-changes`) keep no progress
and claim nothing: after a restart they begin again at `startFrom`, so a
persistent query they feed would keep its restored rows and miss changes made
while the graph was stopped; such a subscriber requires `restartableOutput`,
which they do not provide. The source does not check durability itself at
start or while running. The in-process wrapper in `drasi-source-mysql`
declares the same description (`drasi_mysql_common::capture::declaration`).

Configuration fields are marked by what a change means (`x-drasi-change`):
what the cursor and element identities are bound to is `state`, Restart
fields are `runtime` (the start fields too, for the untracked factories), and
`reconnectBudgetMs` is `live`. The transaction limits are `runtime` although
they may only grow.

## Capture

The source registers as a replica (`COM_REGISTER_SLAVE` with `serverId`) and
requests a binlog dump at a file offset (`COM_BINLOG_DUMP`) or, for
`startFrom: gtid` before the first transaction, after a GTID set
(`COM_BINLOG_DUMP_GTID`). Every frame is checked for its CRC32 checksum,
contiguity (`log_pos` and event size), the format description and the
expected event types. Row images must be complete (`binlog_row_image=FULL`)
and, except in positional mode, carry full metadata
(`binlog_row_metadata=FULL`): column names, primary key flags, signedness,
character sets, ENUM/SET labels.

A transaction is assembled from its GTID (or anonymous GTID) event to its XID
or `COMMIT`. Transaction output buffers the transaction within
`maxTransactionChanges`, `maxTransactionBytes` and
`maxTransactionDurationMs`; a transaction over a limit fails the source
without publishing a prefix and is retried after the limit is raised. Row
output emits each row event's changes as it is decoded (untracked) or expands
a decoded transaction row by row (tracked rows). An update that changes the
key is a delete plus an insert.

### Element identity and types

Element IDs are `mysql:v1:` typed identities over the database, table and key
values (`keys::transaction_element_id`), shared with the bootstrap providers.
The label is the table name. The key is `tableKeys` when configured, else the
primary key; a keyless table without `tableKeys` is refused at start (a column
named `id` is never taken as identity). Positional rows use `@N` property names and
explicit `@N` keys.

| MySQL | Property |
|---|---|
| integers, YEAR | integer (unsigned BIGINT above `i64::MAX` as a decimal string) |
| FLOAT, DOUBLE | float (non-finite rejected) |
| DECIMAL, temporal types | canonical string |
| CHAR, VARCHAR, TEXT, ENUM, SET | string; non-UTF-8 character sets (latin1, cp1250, utf16, ...) are transcoded losslessly with `encoding_rs` from the column's catalog character set |
| BINARY, VARBINARY, BLOB, BIT | list of byte integers |
| JSON | canonical JSON text |
| GEOMETRY and its subtypes | extended WKT, `SRID=4326;POINT(1 2)` |
| VECTOR (MySQL 9) | list of floats |

The schema reader (`SourceSchemaReader`) publishes the captured catalog of the
current activation: one node per selected table with each column's type hint
and description. It reads no database on demand, returns nothing before
capture, and is fenced after Dispose.

## Cursors and binding

- **Transactions:** the cursor is `{version, binding, file, start, end,
  digest}`: the transaction's binlog file, its GTID event offset, its commit
  end offset, and (with retention) a SHA-256 of its raw events. The logical
  sequence is `file number << 32 | end`. Resumption re-reads the committed
  transaction at `start` and compares it with the cursor (`anchor`), so a
  reused or rewritten history fails instead of being reinterpreted.
- **Snapshot boundary (version 2):** a coordinated snapshot hands over at
  `{file, start: 4, end: boundary}` with a constant-size proof of the file's
  identity: a SHA-256 of its format description event (creation time,
  originating server, server version, header lengths, checksum algorithm),
  read by starting the dump at the boundary. With the binding's
  `@@server_uuid` it detects a reset or rewritten binlog; the server refuses
  a boundary beyond the file, and the first event must start exactly at the
  boundary. Verification therefore costs two events whatever the file size,
  at the provider, at every source start and on reconnect. A reset that
  recreates the same file name within the same second on the same server is
  not detected.
- **Progress records:** the transaction factories emit an empty committed
  transaction for every binlog transaction that touches no selected table,
  so committed cursors follow binlog rotation and purging.

The **binding** (format version 2) is a SHA-256 over the facts a cursor
depends on: the scope (`mysql-replication-v2` plus the graph that keeps the
source's progress and the source, never a subscriber),
`@@server_uuid`, the database, the selected table set with each table's key
columns and their declared types, the source, the stream and the configured
start (`snapshot` without its lock timeout). Positional sources wrap it in
`mysql-positional-rows-v2`. Non-key columns are not bound, so adding,
dropping or changing an ordinary column keeps committed cursors. A cursor
written under a different binding (including every version-1 cursor) fails
with the typed `SourceFailure::SchemaChanged`.

## Snapshot handover

`startFrom: snapshot` pairs a `transactions` source with the coordinated
bootstrap provider `drasi.bootstrap-provider/mysql-coordinated`. The source declares
the matching coordination protocol
(`drasi_mysql_common::capture::coordination`) and requires it; the graph
refuses any other provider on its `bootstrap` input when the edge binds.
The source's coordinator (`coordinator.rs`) constructs the source and opens
its query's provider from the same request, so the provider uses the
source's identity, stream, server id, tables, keys, retention and current
activation credentials, and takes no configuration of its own. Each query
snapshots only the selected tables whose label it declares. The provider
samples the server clock, takes `FLUSH TABLES WITH READ LOCK` (bounded by `snapshotLockTimeoutMs`) on one
session, starts `START TRANSACTION WITH CONSISTENT SNAPSHOT, READ ONLY` on
another, pins the selected tables' metadata locks, reads the binlog position
and releases the global lock before scanning through bounded server-side
cursors. The boundary and its file-identity proof are committed by the query
together with the snapshot. On its first start the source waits until a
subscriber has a completed boundary (its port view records it), and admits
live changes only after the retained boundary's file identity matches. The
start never waits for a boundary nobody can give: when every subscriber is
stopped or failed and none has a completed snapshot, or the server no longer
retains the view's position, the source starts without replication, and
`next` opens it once a subscriber's new snapshot gives the view a retained
boundary. Each subscriber resets (AutoReset) or fails (Strict) on its own.
FTWRL
is the only server-wide lock the source family takes, and only while the view
is established.

## Subscribers

A `transactions` source sends one stream of whole transactions; the graph
copies each to every subscriber whose pipe is switched on, and keeps the
source's port view from the positions they save. With `startFrom: snapshot`:

- **Subscribing.** A query that has no saved position takes its own
  coordinated snapshot, also while the source streams. Its pipe is switched
  on when the snapshot starts, and it skips live transactions at or before
  its boundary. The source and the other subscribers are not touched.
- **Returning.** A durable query that returns behind the source sends its
  saved cursor as a catch-up request (`BootstrapCoordination::catch_up`). Its
  paired provider (`MySqlCatchUp`) opens a second, finite binlog reader at
  that cursor: it registers no replica (server id 0, non-blocking dump), so
  the source's own dump thread, its position and the other subscribers are
  untouched. It checks the cursor's binding against the current catalog,
  re-reads and compares the saved transaction (or re-hashes the snapshot
  boundary's file identity), decodes with the live decoder and DDL policy, and
  stops at the binlog head it read when it started. It replays every
  committed transaction after the cursor, including the empty progress
  records, exactly as the source emitted it; its handover is the last
  transaction it replayed. Stop closes the reader at once.
- **History gone.** When the server no longer retains the saved cursor's
  file, the provider answers `ResetRequired`: only that query resets and
  takes a new snapshot (`recovery: autoReset`) or fails (`strict`). A
  query's reset clears its completed handover (the Host keeps only an
  unfinished intent), so the new snapshot starts fresh.
- **Stopping.** A stopped or failed subscriber is excluded from the port
  view, so it holds back neither the source nor the server's binlog: the
  source never purges logs, and the server's own expiry decides how long a
  stopped query can stay away and still catch up.
- **Every subscriber stopped.** When the port view says no running
  subscriber holds the history (`history_unheld`), the source still keeps
  nothing itself: the server's binlog expiry (`binlog_expire_logs_seconds`,
  30 days by default) is the limit, and writes never fail because of it.
  The binlogs the server has purged record the loss: each returning query's
  catch-up checks `SHOW BINARY LOGS` and answers `ResetRequired` for it
  alone.
- **Memory queries.** A query with volatile progress takes a new snapshot at
  every start, and its handover state may be volatile. The query plugin
  refuses transaction limits on a volatile query, so it is configured without
  them and still receives each transaction as one envelope.
- **Unsubscribing.** Removing the query removes its pipe and its entry in the
  port view.
- **Crash.** With a durable view store, the source starts at once from its
  recorded position after a crash, and each durable query catches up from its
  own saved position when it recovers.

With `startFrom: position` the source declares the same coordination
protocol without requiring it (`required: false`), and its paired providers
answer the same catch-up requests:

- **Subscribing.** A new subscriber takes no snapshot: its provider session
  completes at once with nothing, and it starts with the live stream from
  the moment its pipe is switched on.
- **Returning.** A durable subscriber that returns behind the source is
  caught up through the same second binlog reader from the cursor it saved.
  One that saved no cursor yet (it never received a transaction) gets
  `ResetRequired`, as does one whose binlog is gone.
- **Wiring.** Durable queries need the paired provider on the source's
  `bootstrap` input and `bootstrap: true`; the graph refuses a durable query
  that cannot catch up when its edge binds (`CatchUpUnavailable`).

**Bind-time check.** The source never re-reads its stream for a returning
query; it declares catch-up instead (`catch_up` in its coordination offer,
required with `startFrom: snapshot`, optional with `startFrom: position`).
The graph therefore refuses a durable query of a `transactions` source whose
bootstrap lane does not reach the paired provider. A memory query keeps no
saved progress and is never refused. The untracked factories (`changes`,
`untracked-transactions`, `positional-changes`) have no port view and keep no
subscriber position, so the check does not apply to them.

Every factory serves any number of subscribers, so there are no separate
shared source or bootstrap kinds.

## Positional profile

The positional factories support MySQL 5.7.9 or newer and servers without
`binlog_row_metadata=FULL`. Properties are projected by column ordinal and
typed with captured catalog hints. Before admitting rows the source scans the
retained history from its start for catalog-changing statements and checks the
catalog is stable; live catalog changes fence the source. Keys must be
explicit `@N` offsets. There is no coordinated snapshot.

## Retention checks

Startup and every reconnect check that the binlog file at the resume offset
is still listed by `SHOW BINARY LOGS`; otherwise the source fails with the
typed `SourceFailure::PositionUnavailable`, caused by the capture's
`SourceError::PositionUnavailable`. A dump refused
with error 1236 is also `PositionUnavailable`. `retention: untilProcessed`
additionally requires automatic expiry disabled
(`binlog_expire_logs_seconds=0` and `expire_logs_days=0`, or
`binlog_expire_logs_auto_purge=OFF`). The source never changes server
settings and never purges logs.

## DDL policy

Schema statements are `QUERY_EVENT`s. The policy (`drasi_mysql_common::capture::ddl`):

| Statement | Effect |
|---|---|
| Any statement that names no selected table, including DDL on unselected tables and statements logged in another schema | Ignored |
| Administrative statements: `ANALYZE`, `OPTIMIZE`, `REPAIR`, `FLUSH`, `GRANT`, `REVOKE`, `SET`, `SAVEPOINT`, users, roles, routines, triggers, events, views | Ignored |
| `ALTER`/`RENAME`/`DROP`/`CREATE` (`TABLE`, `INDEX`) naming a selected table | The worker re-reads that table's catalog through a separate connection. A dropped or renamed table, or changed key columns or key types, fences with `SourceFailure::SchemaChanged`; any other change is adopted and decoding continues |
| `TRUNCATE` of a selected table | `SchemaChanged` (rows disappear without row events) |
| `DROP DATABASE` of the configured database | `SchemaChanged` |
| Statement-based DML on a selected table | `SourceFailure::Unsupported` |

A new table appearing in a tracked database-wide selection is
`SchemaChanged` (the selected table set is bound); an untracked database-wide
row source adds it, or skips it with a warning when it cannot be captured.
Matching is case-insensitive and conservative: an identifier that only
resembles a selected table causes a harmless re-inspection. The re-read
catalog is the current one, so a source far behind several schema changes may
fence where an exact historical catalog would not. Positional sources keep
their stricter catalog fence.

## Worker

One worker task owns the replication connection. It validates the port
view's confirmed progress on every change (a failed or reset view fences the
source; a stopped subscriber leaves the view and never holds it; durability
is declared and checked at binding), decodes events, queues decoded envelopes and
admits them through a bounded channel (capacity one), expanding tracked rows
lazily.

### Pause

Pause stops at a transaction boundary. A transaction being decoded is
finished first: in untracked row mode its rows keep flowing; in transaction
and tracked row modes its output is held, not emitted. While paused nothing is
decoded or emitted, and the worker acknowledges the pause to the hook. It
keeps reading the socket into a buffer bounded by `maxProtocolBytes`, so the
server's dump thread is not blocked into `net_write_timeout`; heartbeats are
discarded and the dead-peer watchdog keeps running. If the buffer would
overflow, or the connection ends while paused, the worker closes the
connection deliberately and Resume reopens it at the end of the last emitted
transaction (one attempt even when `reconnectBudgetMs` is 0). Resume decodes
the buffered events first. A cancelled or expired Pause leaves the source
running. The SDK `PauseGate` is not used because it has no acknowledgement.

### Reconnection

A transport failure (I/O error, timeout, a dead peer, a binlog stream the
server ended with an EOF packet as it shut down or restarted, or server errors
1040, 1053, 1077-1079, 1152-1161, 1203, 1927, 3169, 4031) reconnects in every mode
with the shared jittered exponential backoff (250 ms doubling to 30 s,
`drasi_contracts::reconnect::BackoffPolicy`) until
`reconnectBudgetMs` is spent; `0` disables it. The worker reconnects at the end
of the last transaction it emitted, so nothing is lost or repeated for
transaction modes and tracked rows; for transaction modes it re-reads that
transaction and compares it with its cursor. Before resuming it checks
`@@server_uuid` (a different server is `SourceFailure::Unsupported`: failover
needs GTID cursors, which are not implemented), the bound facts (tracked
modes: the binding; untracked: key facts of the captured tables) and
retention. Untracked row mode may repeat the rows of a transaction that was
interrupted mid-way, because it emits rows before their commit.
Permanent failures (`SourceFailure`, authentication, protocol violations)
never reconnect. A transport failure that reconnection did not cure, because
`reconnectBudgetMs` is `0` or was spent, fails the source `transient`, so
reconciliation starts it again from its retained position.

The **dead-peer watchdog** fails a read that sees no event or heartbeat for
three `heartbeatIntervalMs` periods (at least `ioTimeoutMs`); this is a
transport failure. When the server kills the dump thread of a lingering
session, re-registering with the same `serverId` replaces it, so the source
needs no `KILL` ownership proof (unlike the stored-procedure reaction's SQL
sessions).

## Lifecycle

| Hook | Behaviour |
|---|---|
| `initialize` | Nothing: parsing validated the configuration. No I/O. |
| `start` | Takes activation credentials. Waits for progress readiness (which may include a coordinated snapshot) bounded only by the host deadline and cancellation; then connects, inspects and opens replication within `ioTimeoutMs`. A failed or cancelled start leaves no worker and keeps a cleanup guard: Stop is required before the next start. |
| `pause` / `resume` | As above. |
| `stop` | `Drain` closes the replication connection gracefully at the next await; `Abort` cancels the worker. Both honour the deadline; on expiry the worker stays owned and a later Stop completes. A worker that had already failed (reported once through `next`) does not fail Stop. |
| `dispose` | Retires the schema reader. Idempotent. The SDK disposes only a stopped source. |

### Erase (owned versus borrowed state)

The source owns no server-side state: no slot, no table, no registration that
outlives its connection (a replica registration ends with the connection).
Query progress is host-owned. The factories do not declare
`erases_owned_state`, and Dispose with `StateIntent::Erase`, which the Host
requests on every removal, is an idempotent no-op beyond retiring the schema
reader. Because erase connects to nothing, it needs no activation
credentials and works on a source that never started in this process. Binlog files are
never purged.

## Management

Updates are planned from the fingerprints the schema's
[change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)
give: a `live` field is applied where the live object takes it, a
`runtime` field restarts or recreates the source keeping its state, and a
`state` field recreates it as a new source is. `PluginManagement::assess` may
only lower the boundary within that class, and `apply` checks it again.
`PluginManagement` classifies every field; see
[CONFIGURATION.md](CONFIGURATION.md#updates).
`reconnectBudgetMs` applies in place after a completed pause. Connection,
credential, TLS, `serverId`, heartbeat, timeout and limit changes apply at Stop
(transaction limits may only grow). Anything the cursor or element identities
are bound to (`stream`, `database`, `tables`, `tableKeys`, `retention`) is a
`state` field, which builds the source again as a new one is (remove it with
erase and add a new one to drop its checkpoint); start fields are a restart only for untracked
factories or before the first checkpoint. `apply` refuses when the current
configuration, the plan or the proposed configuration does not match.

## Security

- `password` and `tlsClientPrivateKeyPem` are the only secret fields; both are top
  level, so hosts resolve them from secret references. `Debug` redacts them.
- Activation credentials (user/password from the host) replace the configured
  user and password for one activation; the context is the configured host
  and port.
- Every TLS connection (`sslMode` `prefer` or `require`) verifies the server
  certificate chain and host name unless `tlsVerify` weakens it explicitly
  (`chain` or `none`, which log a warning; see CONFIGURATION.md).
- Catalog queries use hex string literals (`_utf8mb4 0x...`), and snapshot
  statements quote table names with backticks, doubling embedded backticks
  (`keys::quote_identifier`), so any MySQL identifier is safe.
- Every buffer is bounded by `maxProtocolBytes` or the transaction limits.

## Observability

Readiness changes (streaming, reconnecting with the cause, failed) are logged
through the `log` facade with the component ID; retries, skipped tables,
adopted schema changes and pause-buffer overflows are logged too. The host's
`ControlSender` is bound only for components with a control interface, which
this source does not declare, so readiness is not reported to the host; the
SDK has no metric facility yet (Source X-07).

## Unsupported

- MariaDB (rejected at the handshake) and MySQL before 8.0.20 (5.7.9 for the
  positional factories).
- GTID-based cursors and resumption on another server after a failover:
  checkpoints are file positions bound to `@@server_uuid`. `startFrom: gtid`
  only selects the initial position.
- Statement-based or mixed binlogs, partial row images, partial JSON updates
  (`binlog_row_value_options=PARTIAL_JSON`), binlog encryption on the wire,
  compressed transaction payloads (`binlog_transaction_compression`).

- Inferring identity from a column name: a keyless table needs `tableKeys`.
