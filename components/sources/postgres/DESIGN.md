# PostgreSQL source: design

`drasi-source-postgres` streams a PostgreSQL logical-replication
publication (pgoutput, protocol 1) into a ComputationGraph. It is a
plugin (ABI 0.1.0) with two factories, each at implementation and
configuration version `1`. Connection handling, SCRAM, TLS, pgoutput
decoding, key mapping, bounded transaction assembly, slot management and the
source binding live in `drasi-postgres-common`, shared with the PostgreSQL
bootstrap providers. Neither depends on `drasi-lib`.

Field reference, prerequisites and runbook: [CONFIGURATION.md](CONFIGURATION.md).

## Modes

| Factory | Emits | Progress | Guarantee |
|---|---|---|---|
| `drasi.source/postgres-transactions` | One `SourceTransactionCodec` envelope per committed transaction | Any number of subscribers; its port view (`source_progress`) | Whole commits; a rejected or incomplete commit never publishes a prefix |
| `drasi.source/postgres-changes` | One `GraphChangeCodec` envelope per row change | Any number of subscribers, memory or persistent; its port view (`source_progress`) | Intermediate changes visible; partial transactions resume at the unhandled suffix; transactions of any size |

Factory identity selects the output and cursor format; `persistent` (`drasi.source/postgres-changes`
only) and `coordinatedSnapshot` select whether cursors must survive a
process restart, and the description declares it.

### Declared description

Outputs carry only source replay progress (`untracked` identity, no
replay of their own). The source's progress is its own port view, which the
graph keeps from its subscribers' saved progress; the declared dependency
`source_progress` names the storage that keeps it. The transactions source and
persistent or coordinated change sources require `persistence` of that
storage, so the graph refuses wiring them to volatile (or undeclared) storage
as an `Incompatible` binding before the source exists; they provide
`persistence` and `restartableOutput` on `out`: a subscriber that kept its
position resumes exactly after it. Volatile change sources claim neither and
accept any resource. A managed slot is named after the instance, the graph
and the source's ID, so it requires `stableComponentIds`. A coordinated source, and a volatile
change source whose progress is on no persistent store, start after their
subscribers (`startsAfterSubscribers`). The source does not check durability itself at
start or feedback. The in-process wrapper in `drasi-source-postgres` declares
the same description (`declaration`).

Configuration fields are marked by what a change means (`x-drasi-change`,
the Update column of [CONFIGURATION.md](CONFIGURATION.md)): what the cursor is
bound to is `state`, Restart fields are `runtime`, and `reconnectBudgetMs` is
`live`. The transaction limits are `runtime` although they may only grow.

### Cursors and feedback

Feedback to the server follows **the port view's confirmed position**: the
oldest position the source's running subscribers committed, never plugin-queue
acceptance or the read position. A stopped subscriber does not hold it. The
worker sends standby status every `feedbackIntervalMs`, on server request, and
whenever the view changes; a view below the feedback already sent keeps it
there. At start the transport and change logical numbering begin above the view's
reserved floor, and a coordinated source waits for the first completed
snapshot. The start never waits for a snapshot nobody can complete: when
every subscriber is stopped or failed (the view sets `history_unheld`) and
none has completed one, the source starts without replication, and `next`
opens it from the first snapshot a subscriber then completes. Nothing is
emitted before that boundary; each subscriber resets (AutoReset) or fails
(Strict) on its own.

### Stopped subscribers

While every subscriber is stopped (the view sets `history_unheld`), nothing
confirms the slot, so the source bounds the WAL it keeps itself:
at most `stoppedHistoryLimitBytes` (1 GiB by default) behind the server's WAL
end, as the last XLogData or keepalive reported it. Beyond it, feedback
confirms the oldest WAL the worker has handled (commits at or below its
decoder cursor) as released, and the source logs the release. Writes never
fail because of it.

The slot's confirmed position records the release:

- a returning subscriber's catch-up copies the slot, finds it confirmed past
  the subscriber's position and answers `ResetRequired`, so only that
  subscriber takes a new snapshot (AutoReset) or fails (Strict);
- a reconnect in the same run, and a source started again while the port view
  is still behind the slot, resume replication at the release instead of
  failing.

- **Transactions:** the cursor is the commit LSN plus the source binding.
  Logical sequence is the commit LSN.
- **Changes:** each change carries its commit LSN, offset and count within the
  commit, the previous complete commit and a stable logical sequence. Replay
  after a partial transaction emits only the unhandled suffix; feedback never
  crosses a transaction until all its rows are handled. A commit is buffered
  while it fits `maxTransactionChanges` and `maxTransactionBytes`; a larger
  one streams its rows as they decode, with an unknown count (`count` 0),
  and its commit emits a progress record that completes it. A crash in the
  middle resumes after the last committed row, whatever the limits are then.
  Change outputs declare an ordering rule (`position_policy`) over these positions:
  WAL coverage, never logical counters, and only within one source binding.
  DrasiLib gives it to each subscriber when its edge is installed, and each
  edge drops changes at or before the last position it delivered, so a re-read
  reaches no subscriber twice.

### Several subscribers

One activation serves any number of subscribers, which subscribe, stop,
return and unsubscribe while it streams; none of these restarts the
walsender or changes another subscriber's changes or their order. Both
factories work this way, so there are no separate shared source or bootstrap
kinds.

- **Snapshots.** Only a source's first coordinated snapshot creates the main
  slot. A later subscriber's snapshot is exported from a temporary slot at
  its exact consistent point, with the main slot's binding, while the source
  streams. The pipe was switched on before, so the subscriber skips the
  queued changes its snapshot covers.
- **Live starts.** Without `coordinatedSnapshot` the source starts on its
  own slot (managed, or the configured one) and still offers catch-up,
  without requiring its provider. A persistent subscriber bootstraps through
  the paired provider node, which starts it with the live stream, without a
  snapshot (`LiveStartProvider`), so the graph can catch it up later.
- **Catch-up.** A returning persistent subscriber reads what it missed from
  a temporary copy of the main slot, up to the source's furthest emission,
  which the source shares with its coordinator's providers. Its last record
  carries the source's own number for that position; earlier ones are
  numbered between its saved number and that one. When the main slot has
  confirmed past its position, it resets or fails alone. See the
  [bootstrap library](../../bootstrap-providers/postgres/README.md#catch-up-of-a-returning-subscriber).
- **Binding.** Every configuration declares catch-up in its coordination
  offer (`catch_up`), required with `coordinatedSnapshot` and optional
  without it. The source does not re-read for a returning subscriber, so the
  graph refuses a persistent subscriber whose bootstrap lane does not reach
  the paired provider when its edge binds (`CatchUpUnavailable`). A memory
  subscriber keeps no saved progress and is never refused.
- **Feedback** follows the port view's confirmation only. That confirmation
  can be beyond what this activation emitted: after a restart that resumed
  from an older subscriber, a sibling's position saved before the restart
  becomes the oldest once that subscriber leaves. Every active subscriber has
  handled it, so it is sent; only its binding, and a number no higher than
  any the source sent, are checked.
- **Re-reads.** A reconnect resumes from the view's oldest position and keeps
  the logical numbering: a change sent again is numbered above everything sent
  before, and every edge drops what it already delivered. A slot that
  already confirmed beyond a partial position's previous commit can still
  resume it, as long as it has not passed that position's own commit.

### Progress records

A progress record is an output without changes that subscribers commit as this
source's cursor: a `ChangePosition` without an offset and with a logical
sequence for change outputs (`GraphChangeCodec::encode_source_progress`), an
empty committed transaction for whole-transaction outputs. The source emits
one at a position proven to hold no unhandled change:

- **Quiet publications.** Feedback follows committed cursors only, so while
  the selected tables are quiet and the database is busy the slot would
  retain WAL without bound. Once nothing is open or queued and nothing has
  been emitted for 30 seconds, a commit without selected changes (other
  published tables, or empty transactions before PostgreSQL 15) becomes a
  record at its commit LSN, and a primary keepalive becomes a record at its
  WAL end minus one. Every commit before a keepalive's WAL end has already
  been sent, and every later commit is at or after it, so nothing is
  skipped. Other empty commits are dropped. Subscribers commit the record and
  feedback, and the slot, follow.
- **Streamed transactions.** The commit of a transaction that outgrew the
  buffering limits (change outputs).

A fresh start needs no record of its origin: the slot's confirmed position
(or `startLsn`) is server-side state, and feedback never passes the
committed cursor.

### Binding

The binding is a SHA-256 over the facts a cursor depends on: the server's
system identifier and database, the slot, the publication and its operations,
the selected tables with their key columns, key column types and replica
identity, row filters, the source and the stream (format version 2). Every
committed cursor carries it; a cursor whose binding no longer matches is a
`SchemaChanged` failure.

Of a table's columns, the binding covers only the key columns: adding,
dropping or retyping a non-key column does not invalidate cursors, and the decoder follows
pgoutput's relation messages. Key, replica-identity, publication and slot
changes do invalidate them. A table joining an all-tables publication
(`tables` empty) is a `SchemaChanged` failure at runtime; with explicit
`tables`, other tables are ignored.

### Element identity

Snapshot and live rows share `drasi-postgres-common`'s key encoding
(`pg:v1:[namespace, table, sorted key pairs]`) and type mapping. Labels are
`table` in `public`, otherwise `schema.table`. Key-changing updates emit a
delete and an insert; unchanged TOAST values are omitted (or taken from a
`REPLICA IDENTITY FULL` old tuple for key changes).

## Slots

Managed ownership derives a prefix from SHA-256 over the instance, graph and
component identifiers: the graph's prefix (`drasi_` + 10 hex digits + `_`,
shared by every managed slot of the graph) and 13 hex digits of the source.
The live slot is the prefix plus `_` and 32 more hex digits; coordinated
providers create `prefix_<uuid>` slots. Both factories offer DrasiLib an
owned-state inventory (`OwnedStateInventory`): with a live source's settings
it lists the source prefixes of the graph's slots that belong to no live
source, and erases one by dropping its slots as an erasing removal does
(`drop_slots`).
The first coordinated snapshot creates the source's main slot; later
snapshots and catch-ups use temporary slots under the same prefix, which end
with their session. Every slot this source owns therefore matches
`^prefix_[0-9a-f]{32}$` in its database, and nothing else does. That makes erasure exact without persisted
markers, and lets a later process, or the provider in another library,
derive the same names.

- A managed live slot is created only when no checkpoint exists and the slot
  is absent (by catalog lookup, not error text; a concurrent create of the
  same derived name, SQLSTATE 42710, is the same slot). A missing slot with a
  checkpoint is `PositionUnavailable`.
- A coordinated provider records its slot in the committed cursor; the source
  streams only from a slot whose name it owns.
- External slots are never created or dropped.
- Erasing disposal lists slots with the prefix, refuses if any is active
  (`SourceFailure::StateInUse`), and drops each with `DROP_REPLICATION_SLOT`, treating
  SQLSTATE 42704 (already gone) as success. It is idempotent and safe to retry.

## Worker

One owned worker per activation reads CopyData and decodes each pgoutput
message once into the changes of unhandled transactions. Whole-transaction
outputs assemble a bounded `SourceTransactionBuilder`; change outputs encode
rows directly, so no transaction is encoded twice. Envelopes go into a
capacity-one channel that `next` drains. Under backpressure it keeps sending
feedback and enforces the transaction deadline (change outputs apply it only
while buffering a commit).

### Transaction size

- **Whole-transaction outputs** keep atomicity: a commit beyond
  `maxTransactionChanges`, `maxTransactionBytes` or
  `maxTransactionDurationMs` fails the source with a typed
  `SourceTransactionError::Limit` (or `Deadline`) before any of it is
  published or acknowledged, so the slot retains its WAL from that commit.
  Raising the limit and restarting replays it whole.
- **Change outputs** stream a commit beyond the size limits (see Cursors); size
  never stops them.

### Reconnection

A transport failure (I/O errors, timeouts, server shutdown and connection
SQLSTATEs 57P0x, 08xxx, 53xxx, and 55006 for a slot held by a terminating
walsender) reconnects in **every** mode with the shared jittered backoff (250 ms
doubling to 30 s, `drasi_contracts::reconnect::reconnect_loop`) until `reconnectBudgetMs` is spent,
bounding each reopen by `ioTimeoutMs`, logging `Reconnecting` and `Ready`, and
reopening nothing while paused. A reconnect revalidates
retention and the binding, then resumes at the committed cursor:

- transactions resume at the committed commit LSN;
- changes rewind to the port view's confirmed change cursor.

Output after the cursor is replayed, exactly as after a restart; each edge
drops what it already delivered. Permanent failures (`SourceFailure`,
decoding errors, a fenced or reset view, exceeded limits) never reconnect. Host-name resolution
failures (`AddressUnresolved`) are transient: a restarting server behind a
headless Kubernetes Service returns NXDOMAIN for a while.

## Lifecycle

| Hook | Behaviour |
|---|---|
| `initialize` | Nothing: construction validated the resolved configuration. No I/O. |
| `start` | Takes activation credentials if supplied, connects, ensures the slot, validates retention and the binding, checks the cursor is still retained, and starts streaming, all within the smaller of `ioTimeoutMs` and the host deadline, and abandoned on cancellation. After a failed start the source requires a stop before it starts again. |
| `pause` | Asks the worker to stop at the next transaction boundary: an open commit is assembled first and held (a streaming transaction of change outputs stops at once, its changes carry partial cursors), nothing more is read or emitted, and feedback continues so `wal_sender_timeout` does not disconnect. Returns once the worker acknowledges, within the deadline; on timeout or cancellation the pause is withdrawn. A reconnecting worker acknowledges the pause and reopens nothing until Resume. |
| `resume` | Lifts the gate; held output is emitted. |
| `stop` | `Drain`: final feedback at the committed cursor, then CopyDone and Terminate. `Abort`: the worker is cancelled. Both honour the host deadline and keep the worker owned on timeout, so a later stop can finish cleanup. A replication failure already reported through `next` does not make stop fail. The activation's credentials end with it. |
| `dispose` | The SDK disposes only a stopped source. `Preserve` does nothing. `Erase` drops this source's managed slots (see above), connecting with the dispose's activation credentials when the host supplies them, so a source reconstructed after a restart and removed without starting can still log in. |

## Management

Updates are planned from the fingerprints the schema's
[change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)
give: a `live` field is applied where the live object takes it, a
`runtime` field restarts or recreates the source keeping its state, and a
`state` field recreates it as a new source is. `PluginManagement::assess` may
only lower the boundary within that class, and `apply` checks it again.
`PluginManagement` classifies every field (table in
[CONFIGURATION.md](CONFIGURATION.md#settings)). InPlace (`reconnectBudgetMs`)
applies to the running worker after a completed pause. Restart fields apply
while stopped. Fields the cursor is bound to are `state` fields: a change builds
the source again as a new one is and rebuilds its subscribers, but this source
cannot rebuild its slot for the new binding, so remove it (with erase) and add a
new one instead. A `startLsn` change is a Restart only while the live object sees no
committed cursor (the assessment's fingerprint names that fact, and apply
re-assesses).

## Security

- TLS through rustls (ring provider) always verifies the certificate chain
  against the system trust store and the host name; `tlsCaPem` adds trust
  roots. `prefer` falls back to plaintext only
  when the server answers the SSLRequest with `N`, never after a failed
  handshake. SCRAM-SHA-256, MD5 and cleartext password authentication are
  supported; use TLS with the latter two.
- `password` is a top-level secret field; `Debug` output redacts it.
  Activation credentials replace `user` and `password` per activation (and
  per erasing dispose); they are never retained after stop.
- Catalog queries quote every literal and identifier; slot names are
  restricted to lowercase letters, digits and underscores.

## Schema discovery

`source_schema_reader` opens a short-lived ordinary connection, with the
current activation's credentials (schema reads run only while started), and
describes the selected publication tables: labels as emitted, property types matching
the decoder's values (integers, floats and numerics as numbers, booleans,
timestamps; dates, times, JSON, UUID and bytea as strings; arrays untyped).

## Unsupported

- TRUNCATE. A publication that publishes it is refused at
  start. A TRUNCATE of a selected table published later (after `ALTER
  PUBLICATION`) fails the source with a typed `Unsupported` before anything
  of its transaction is published; a TRUNCATE of only unselected tables is
  ignored. The graph has no typed source reset to express a TRUNCATE, so
  removal with erase and re-addition rebuilds the queries.
- Tables without a usable key.
- PostgreSQL 12 and older; coordinated snapshots need 15.
- Two-phase transactions and pgoutput protocol 2 streaming of in-progress
  transactions (change outputs stream committed transactions themselves),
  failover slots and timeline changes.
- Automatic recovery from a lost slot or a schema change: both need removal
  with erase and re-addition.
