# SQL Server source: design

`drasi-source-mssql` streams SQL Server change data capture
(CDC) into a ComputationGraph. It is a plugin (ABI 0.1) with one
factory, `drasi.source/mssql-changes`, at implementation and configuration version
`1`. The CDC engine (settings, catalog and binding, value mapping, paging,
snapshots and owned markers) lives in `drasi-mssql-common::cdc`, shared
with the SQL Server bootstrap providers; the SQL Server client (TLS, trust,
authentication, connect, error classification) lives in
`drasi-mssql-common::client`, shared with the stored-procedure reaction. Neither
depends on `drasi-lib`.

Field reference, prerequisites and runbook: [CONFIGURATION.md](CONFIGURATION.md).

> **Qualification status.** Live SQL Server qualification is explicitly
> deferred by the user (CW-78; see
> `components/host-sdk/tests/fixtures/mssql/README.md`). Everything
> below is verified with unit tests against an in-memory implementation of
> the database seam (`CdcSession`) and with database-free Host checks. The
> SQL text itself, the server's CDC group shapes (see [Grouping](#grouping)) and the commit-time
> conversion have not run against a real server. The live test modules are
> kept compiling and current for a future authorized run.

## Scope

One envelope per CDC row change (`GraphChangeCodec`), replayed from the
source's port view (`source_progress`): the oldest committed cursor of its
running subscribers. Initial data comes from the
paired providers in
[`drasi-bootstrap-provider-mssql`](../../bootstrap-providers/mssql), which take
the same settings.

## Architecture

```
start ──► wait for view ─► connect ─► read catalog + check grants ─► check cursor ─► spawn worker
                                                                                          │
worker loop: [pause gate] ─► emit queued change ─► observe view ─► poll one page ─► queue │
                     ▲                                │ origin uncommitted: hold │ transport error
                     └─────────────── idle (pollIntervalMs) ◄────────────────────┘ ─► reconnect (backoff)
next() ◄── capacity-one channel ◄── worker
```

The component (`component.rs`) owns lifecycle and management; the worker
(`worker.rs`) owns one session, the catalog, the read cursor and a queue of
at most one page. `next` only receives from a capacity-one channel, so a
cancelled `next` never abandons SQL work.

### The database seam

`CdcSession` is every question the engine asks SQL Server: database
identity, capture instances, table facts, change-table permission, a catalog
fingerprint, time zone, LSN bounds, group keys and row ranges, and marker
erase. `TiberiusSession` implements it with parameterized SQL; the tests use
`cdc::memory::MemoryDatabase` (feature `test-support`), which models
change tables, retention, catalog changes, transport faults and blocking
queries. Paging, cursors, grouping, binding, retry classification, pause,
stop, reconnect and erase are all written against the trait.

## CDC polling model

A poll reads one page (`drasi_mssql_common::capture::paging`):

1. If the catalog fingerprint changed (a cheap query over
   `cdc.change_tables` and the source tables' `modify_date`), reread the
   catalog. A different binding is `SchemaChanged`; anything else (a
   non-key column) is adopted.
2. Read `sys.fn_cdc_get_max_lsn()` and every capture instance's
   `sys.fn_cdc_get_min_lsn` in one round trip each. A cursor ahead of the
   maximum, or behind a minimum, is `PositionUnavailable`.
3. Read at most `maxRows + 1` change-group keys `(lsn, seqval, table)` after
   the cursor with one query: per-table `TOP` branches merged by a global
   `TOP`, so no table can hide an earlier key.
4. Fetch each table's rows for its keys with **one range query per table**
   rather than one query per group,
   decode the groups and fill the page until `maxRows` changes or `maxBytes`
   of record payload.
5. Recheck retention. Only then is the page's boundary returned.

A capture instance replaced after step 1 leaves the old instance without a
retained minimum. Before a poll reports such a `PositionUnavailable`, it
reads the catalog again: a changed binding is reported as `SchemaChanged`,
as if step 1 had seen it.

`maxRows` is the page size in groups and changes; `maxBytes` bounds the
record payload of a page (both images of an update count), and one change
must fit. There is no `maxBytes/128` heuristic.

### Cursor

A cursor is `{version 1, binding, lsn, row}`. `row = None` covers the whole
commit LSN; a row cursor `(seqval, table object, image ordinal)` covers one
emitted image. A page's boundary is the maximum LSN only when the key read
proved the interval exhausted and every change fit; otherwise it is the last
emitted change's row position. A row cursor's own group is read again for
its remaining images (a key change emits a delete at ordinal 0 and an insert
at ordinal 1, which may land on different pages) without counting toward the
page window, so paging always progresses.

### Binding

The binding is SHA-256 over: a version tag, the database's
`service_broker_guid` and name, and for each selected table its schema,
name, object ID, capture instance and change-table object, key columns and
key column base types. **Host and port are not bound**: a DNS or
availability-group listener rename keeps every cursor. **Non-key columns
are not bound**: adding a column to a table does not change its
capture instance, and a capture instance's columns never change. Bound
facts that change fail with a typed `SchemaChanged`:

- a new or replaced capture instance on a selected table (SQL Server allows
  two during a migration; the source refuses the ambiguity);
- a key column change, a retyped key column, an explicit `tableKeys` change
  (configuration, so refused by update planning);
- with empty `tables`, a capture instance on a new table.

Capture-instance changes on **unselected** tables are ignored.

### Grouping

A group `(lsn, seqval, table)` must be a single insert (2) or delete (1), or
an update before/after pair (3, 4). An update whose key changed becomes a
delete and an insert. Any other shape (three images, an unpaired image)
fails with a typed `Unsupported` error rather than being guessed at. Whether
SQL Server emits split updates or several `__$command_id` rows for one
`(lsn, seqval)` in practice needs a live server and remains open.

### Commit times

`effective_from` is the commit time in UTC. The range query converts with
`sys.fn_cdc_map_lsn_to_time(__$start_lsn) AT TIME ZONE @zone`, which yields
a `datetimeoffset` carrying the offset **in force at that commit**, so
historical commits across a DST change are correct, not shifted by today's
offset. The zone is `serverTimeZone` (checked
against `sys.time_zone_info`) or, when absent, `CURRENT_TIMEZONE_ID()`
(SQL Server 2022 and Azure SQL). An older server without `serverTimeZone`
fails at start with an actionable `Unsupported` error rather than guessing.

## Data mapping

Labels are the table name; element IDs are `schema.table:key` (multiple key
values joined by `_`, with `%` and `_` escaped), shared with the bootstrap
providers through the shared CDC engine (`drasi_mssql_common::capture::engine`). Primary keys come
from the catalog for the selected tables only, not for every table in the
database; `tableKeys` overrides them. Key columns must
be captured and of a keyable type.

Values are converted in SQL so no type rejects a table:

| SQL Server type | Value | Schema type |
|---|---|---|
| tinyint, smallint, int, bigint | integer | Integer |
| float, real, smallmoney, decimal/numeric with precision ≤ 15 | float (exact for ≤ 15 digits) | Float |
| decimal/numeric with precision > 15, money | exact decimal text | String |
| bit | boolean | Boolean |
| datetime, datetime2, smalldatetime | local date-time | Timestamp |
| datetimeoffset | zoned date-time | Timestamp |
| date, time | ISO text | String |
| char, nchar, varchar, nvarchar, text, ntext | text | String |
| uniqueidentifier | lowercase text | String |
| binary, varbinary, image, rowversion | `0x` hex text | String |
| json (SQL Server 2025) | structured value | Json |
| xml, geography, geometry (WKT), hierarchyid, sql_variant | text | none |
| anything else (CLR types, vector, …) | NULL | none |

Identifiers may be bracket-quoted (`[Sales Ops].[Order Lines]`); every name
is re-quoted before it reaches SQL and catalog lookups bind names as
parameters.

## Port view and recovery

### Declared description

Outputs carry only source replay progress (`untracked` identity). The
source's progress is its own port view, which the graph keeps from the
committed cursors of the queries and durable middleware it feeds: the oldest
cursor its running subscribers saved, and a reserved floor for its numbering.
The optional `source_progress` binding names the IndexBackend resource that
keeps the view. Either binding is accepted. On a resource that provides
`persistence` the source provides `persistence` and `restartableOutput` on
`out`; on any other it claims neither, which satisfies no downstream
requirement, and it starts after its subscribers (`startsAfterSubscribers`), because
its view is ready only once each subscriber has recovered its progress. With a
`barrierTable` it owns markers named after its ID, so it requires
`stableComponentIds`. The source does not check durability at start. It
numbers its changes above the floor it read at start, and serves any number of
subscribers.

Configuration fields are marked by what a change means (`x-drasi-change`,
the Update column of [CONFIGURATION.md](CONFIGURATION.md)): unsupported fields
are `state`, Restart fields `runtime` and InPlace fields `live`.

The source declares its **ordering rule** (`input_position_policy`): its CDC
cursors in `(lsn, seqval, table, image)` order, with a commit boundary after
every row of its LSN. Each subscriber's edge and input progress drop changes
at or before its saved position by that rule, so a restart from the oldest
subscriber's position repeats nothing for the others, and a late subscriber
skips what its snapshot or catch-up covered.

### Subscribers and catch-up

A subscriber may subscribe, unsubscribe, stop or restart at any time; the
source and its other subscribers are not restarted, delayed or renumbered.

- **Stopping.** A stopped or failed subscriber leaves the view, so it never
  holds the source. The source never holds CDC history either: the CDC
  cleanup job purges change rows by age, whatever the subscribers saved.
- **Every subscriber stopped.** When the port view says no running
  subscriber holds the history (`history_unheld`), the CDC cleanup retention
  (`sys.sp_cdc_change_job @job_type = 'cleanup', @retention = …`, three days
  by default) is the limit; the source keeps nothing itself, and writes never
  fail because of it. Each capture instance's minimum LSN records the loss:
  a returning subscriber's catch-up checks it and answers `ResetRequired`
  for that subscriber alone.
- **Returning.** The coordination offer declares `catch_up`, with or without
  a `barrierTable`. A returning subscriber's paired provider is opened by
  `open_catch_up` (`drasi_mssql_common::capture::catch_up`): on **its own
  session**, it checks that the saved position `P` is still retained under
  the same binding, takes the head `H = sys.fn_cdc_get_max_lsn()`, and reads
  the change tables from `P` through `H` in bounded pages. Each change is
  encoded exactly as the live worker encodes it; its number continues from
  the subscriber's saved sequence, one per change, so it never passes the
  live stream's number for the same position. It completes with the watermark
  `Cursor::boundary(binding, H)`, and the subscriber's edge takes only the
  live changes after it. The live worker never waits for it.
- **History gone.** When cleanup passed `P`, the database was restored, or a
  capture instance or key changed, `prepare` returns `ResetRequired`: only
  that subscriber resets or fails, as its recovery policy says. Cleanup that
  overtakes a catch-up mid-read fails that session; its retry resets.
- **Binding.** The source never re-reads its stream for a returning
  subscriber; every configuration declares catch-up instead, without
  requiring the provider. The graph therefore refuses a committed-progress
  subscriber whose bootstrap lane does not reach the paired provider when its
  edge binds (`CatchUpUnavailable`). A memory subscriber keeps no saved
  progress and is never refused.
- Without a `barrierTable` the coordinator cannot take a gap-free snapshot:
  its provider starts a new subscriber with the live stream, without a
  snapshot (`LiveStartProvider`), and catches it up the same way when it
  returns. A committed-progress subscriber must reach the paired
  `drasi.bootstrap-provider/mssql-coordinated` provider on its bootstrap lane, or the graph
  refuses its edge (`CatchUpUnavailable`).
- Catch-up replays every selected table's changes, as the live stream does;
  the subscriber ignores labels it does not read.

### Replay

Replay starts at the port view's confirmed cursor. A view without a cursor
starts at `startPosition`:

- `current` resolves the maximum LSN and emits it as a **progress-only
  record** (an empty change set carrying the source position,
  `GraphChangeCodec::encode_source_progress`) before anything else. Polling
  is held until a subscriber has committed a cursor, so the origin is durable
  before any change is published: a restart, even with a new source object,
  resumes there and delivers changes made while the process was down. A
  restart before a subscriber committed the record re-resolves `current`,
  which loses nothing because nothing was published.
- `beginning` is each capture instance's retained minimum; it needs no record.

The worker follows the port view's confirmed progress. A failed or reset
view, a lost or regressed cursor, and a cursor under another binding fail the
source. A subscriber that stops or restarts leaves the view, so it neither
fails nor holds the source; a running subscriber's edge applies backpressure
as usual.

While the selected tables are idle, an empty page's boundary (the maximum LSN
the poll proved empty) is emitted as a progress record when the database's
maximum LSN has moved past the last emitted position, at most once every 30
seconds of quiet. Committed cursors therefore follow CDC retention, and a
restart after the cleanup job removed the rows before that boundary resumes
instead of reporting `PositionUnavailable`. This is the principle the MySQL
transaction factories follow with empty committed transactions.

Logical sequences stay above the view's checkpoint, its reserved transport
floor and this object's earlier allocations.

### Replay retention

The source declares `replay_retention = LOCAL_PROCESS_RESTART`.
CDC change tables do survive power loss, but that does not make a stronger
claim true: the cleanup job purges change rows by age (three days by
default), so recovery after an outage longer than retention (while the
process is down, no record advances the cursor) is conditional on it.

## Snapshot handover and markers

The coordinated provider briefly takes shared table locks, fixes a
SNAPSHOT-isolation view while no selected-table write can commit, commits a
marker row into the administrator-provisioned `barrierTable` in the
transaction that releases the locks, waits for it in the barrier's change
table and returns that LSN as the cut. The scan reads row versions and never
blocks writers (see the bootstrap provider README). Each marker's `token` is a
`uniqueidentifier` whose first 64 bits derive from the graph and **this
source** (`SHA-256("drasi.mssql/marker/v1", graph, source)`), with 64 random
bits after. The provider deletes its marker after every attempt; a crash or
failed cleanup can leave one behind.

**The source owns its markers.** Erasing removal deletes every marker with
this source's prefix (`DELETE … WHERE UPPER(LEFT(CONVERT(char(36), token),
18)) = @prefix`), and nothing else; a missing barrier table or no matching
rows is success, so a retry is safe. The bootstrap provider does **not** sweep:
bootstrap providers have no erase hook, and a startup sweep could delete
the marker of a snapshot still in progress. Without `barrierTable` the
source owns no external state and erase is a documented no-op. Erase
connects with the activation credentials the host resolves for the
erasing dispose (`DisposeContext::credentials`), falling back to the
last activation's credentials or the literal login, so a source rebuilt
after a process restart erases its markers without starting first.

## Lifecycle

| Hook | Behaviour |
|---|---|
| `initialize` | Nothing: construction validated the configuration. No I/O. |
| `start` | Takes activation credentials, waits for the port view to be ready (a stored view is ready at once), connects, reads the catalog (checking SELECT on each change table), checks the committed cursor's binding and retention, and starts the worker — all within the host deadline and abandoned on cancellation (a pre-cancelled start returns `Cancelled` without connecting; an expired one is retryable). A failed start requires a stop before the next start. |
| `pause` | Asks the worker to stop at the next page boundary: an in-flight query finishes, queued changes are held, nothing more is read or emitted. Returns once the worker acknowledges; on timeout or cancellation the pause is withdrawn and the source keeps running. A reconnecting worker acknowledges the pause and reopens nothing until Resume. |
| `resume` | Lifts the gate; held changes are emitted. |
| `stop` | Abandons a query in flight at once, in both modes, and drops its connection, so a read blocked on an unresponsive server never holds the stop; the read cursor has not moved, so nothing is lost. `Drain` closes an idle session gracefully (bounded by `commandTimeoutMs`, at most 5 s); `Abort` cancels the worker task. Both honour the host deadline (without one, twice `commandTimeoutMs`) and keep the worker owned on timeout (retryable), so a later stop completes it. A polling failure already reported through `next` does not make stop fail. |
| `dispose` | The SDK disposes only a stopped source. `Preserve` does nothing; `Erase` deletes this source's orphaned markers (above). |

**Tiberius cannot send a TDS ATTENTION**, so no query can be cancelled in
place. Pause therefore waits for the in-flight query (each round trip is
bounded by `commandTimeoutMs`); Stop drops the connection, and SQL Server ends
the request when it notices the closed connection.

### Reconnection

A transport failure — classified by type (`std::io::Error`, timeouts, the
connect timeout, Tiberius I/O, protocol and routing errors) or SQL Server
error number (1205, 1222, 3960, 3961, in-memory OLTP conflicts; 233, 64,
4221, 10053, 10054, 10060, 10928, 10929, 40197, 40501, 40613, 49918–49920)
and never by message text — drops the session and reconnects with
the shared jittered backoff (250 ms doubling to 30 s,
`drasi_contracts::reconnect::reconnect_loop`) until `reconnectBudgetMs` is
spent, bounding each reopen by `connectTimeoutMs` plus `commandTimeoutMs`,
logging `Reconnecting` and `Ready`, and reopening nothing while paused. An
I/O error that describes the request or local configuration (permission
denied, invalid input or data, unsupported) is not a transport failure. A
reconnect rereads the catalog and requires the same binding, then
resumes at the worker's **read cursor**: everything before it was already
queued in this worker, so nothing is lost or replayed within an activation.
After a restart the source resumes at the port view's confirmed cursor
instead. Typed failures (`SchemaChanged`, `PositionUnavailable`,
`Unsupported`), authentication and permission errors never reconnect.

## Management

Updates are planned from the fingerprints the schema's
[change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)
give: a `live` field is applied where the live object takes it, a
`runtime` field restarts or recreates the source keeping its state, and a
`state` field recreates it as a new source is. `PluginManagement::assess` may
only lower the boundary within that class, and `apply` checks it again.
`PluginManagement` classifies every field (table in
[CONFIGURATION.md](CONFIGURATION.md#settings)); assessment is pure.

- **InPlace** (after a completed pause): `pollIntervalMs`, `maxRows`,
  `maxBytes`, `reconnectBudgetMs`; the worker reads them before each poll or
  reconnect.
- **Restart** (while stopped): connection, TLS, credentials, timeouts,
  `serverTimeZone`, `startPosition`.
- **State**: `stream`, `database`, `tables`, `tableKeys`, `barrierTable` —
  what cursors and markers are bound to. A change builds the source again as a
  new one is; it cannot rebuild its cursors for the new binding, so remove it
  (with erase) and add a new one instead.

`apply` refuses when the current configuration no longer matches, the plan
changed, the proposal is invalid, or the boundary was not established.

## Security

- `encryption` defaults to `required` (TLS for the whole session, server
  certificate verified). `loginOnly` and `disabled` are explicit opt-ins and
  log a warning at start, as does `trustServerCertificate`. `tlsCaPem`
  adds trust roots; `hostNameInCertificate` overrides the expected name.
- SQL Server keeps its own `encryption` setting rather than the shared
  `sslMode` (`disable`, `prefer`, `require`) of the PostgreSQL and MySQL
  components: `loginOnly`, TLS for the login packet and plaintext afterwards,
  has no `sslMode` value, and there is no opportunistic SQL Server mode.
- `password` is the only secret, a top-level field; `Debug` redacts it.
  Activation credentials replace the literal login per activation:
  username/password as SQL authentication, a token as a Microsoft Entra ID
  access token (`AADToken`). A provider-bound source never falls back
  to literals. The factory declares `HostServices::credentials`, and the
  coordinator passes the bound identity's on-demand credentials to the
  source it builds (`MsSqlSource::with_credential_renewal`,
  `src/credentials.rs`, `ActivationIdentity`). Each later connection of the
  activation (a reconnection, a schema read, a paired snapshot or
  catch-up) asks for new credentials, unless the token in use has a known
  expiry more than five minutes away; every connection then uses the
  renewed credentials. A busy or unavailable identity is retried within
  `reconnectBudgetMs`, and a refusal fails the source as an authentication
  failure. The on-demand service closes with the activation: after Stop a
  paired provider reuses the last credentials. Without an identity bound
  the source uses its literal login and renews nothing.
- All values are bound parameters; object names come from the catalog or
  validated configuration and are bracket-quoted.
- The login needs read access only: catalog views, `cdc.change_tables`, the
  CDC functions, and SELECT on each selected change table. Erasing removal
  additionally needs DELETE on `barrierTable`.

## Observability

Logs go through the `log` facade: transport warnings at start, columns
streamed without a schema type, the release of a held origin once a
subscriber commits it, each reconnect attempt and its success, erased marker counts, and a
worker failure. Errors keep their causes and typed `SourceFailure` variants.

## Known limitations

- Live qualification is deferred (above); the CDC group shapes (see [Grouping](#grouping)) are unverified.
- A process that stays down for longer than CDC retention fails on restart
  with `PositionUnavailable` (see replay retention); while it runs, idle
  progress records keep cursors inside retention.
- No column-exclusion list; bulky columns are always read.
- Tiberius has no ATTENTION; see Lifecycle.
- Windows integrated authentication is not supported.
