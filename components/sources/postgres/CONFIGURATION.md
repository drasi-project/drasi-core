# PostgreSQL source: configuration

Every factory takes one flat camelCase object: the mode fields, plus the
shared settings below. The coordinated bootstrap providers in
[`drasi-bootstrap-postgres`](../../bootstrap/postgres) take the
same settings beside their `source` and `stream`, so the source and its
provider compute one binding and one managed slot identity.

```json
{
  "stream": "orders",
  "host": "db.internal",
  "database": "shop",
  "user": "drasi",
  "password": {"secret": "postgres-password"},
  "sslMode": "require",
  "publication": "drasi_orders",
  "tables": ["public.orders", "public.order_lines"]
}
```

`password` is the only secret field. A host accepts only a secret reference
for it, never a literal. It may be omitted when the host supplies activation
credentials (username and password or token), which then replace `user` and
`password` for that activation.

## Factories and mode fields

| Factory | Output | Progress binding | Mode fields |
|---|---|---|---|
| `drasi.postgres/transactions` | `SourceTransactionCodec`: whole commits | `source_progress` (atomic persistent query) | `coordinatedSnapshot` |
| `drasi.postgres/changes` | `GraphChangeCodec`: one envelope per row change | `source_progress` | `coordinatedSnapshot`, `persistent` |

| Field | Type | Default | Notes | Update |
|---|---|---|---|---|
| `stream` | string | required | Output stream identifier on every change. | unsupported |
| `coordinatedSnapshot` | boolean | `false` | Start from a snapshot taken by the paired coordinated provider: the first one creates and hands over the managed main slot, later subscribers' snapshots use temporary slots while the source streams. The source then declares and requires its coordination protocol, and its coordinator opens the provider (which takes no configuration) from this source's settings; the provider also catches a returning subscriber up from a temporary copy of the main slot. A persistent subscriber must bootstrap through the source (the provider on the source's `bootstrap` input), or the graph refuses it at binding. Requires managed slot ownership and no `startLsn`; `drasi.postgres/changes` also requires `persistent`. Without it the source starts on its own slot and still declares catch-up, without requiring its provider: a persistent subscriber bootstraps through the same provider node, which starts it with the live stream (no snapshot) and catches it up from a temporary copy of the source's slot when it returns. | unsupported |
| `persistent` | boolean | `false` | Rows only. Committed rows survive a process restart: the source declares that its progress resource must be durable, and the graph refuses a volatile binding. | unsupported |

The source's progress is its own port view, which the graph keeps from the
progress its subscribers save: it resumes after the oldest position its running
subscribers saved, numbers its changes above the view's reserved floor, and
serves any number of subscribers. The optional `source_progress` binding names the
IndexBackend resource that keeps the view across a crash. The transactions
factory and persistent or coordinated rows declare a durable requirement on
it: bind storage that declares durability (persistent indexes); volatile or
undeclared storage is refused at binding, before the source starts, as an
`Incompatible` failure on the source node. Without the binding the view lasts
for the process.

## Settings

| Field | Type | Default | Range and notes | Secret | Update |
|---|---|---|---|---|---|
| `host` | string | `localhost` | Host name or address; TLS verifies it. | | Restart |
| `port` | integer | `5432` | 1..=65535. | | Restart |
| `database` | string | required | At most 63 bytes. Must equal the server's reported database. | | unsupported |
| `user` | string | required | Needs `REPLICATION` and `SELECT` on published tables; managed slots also need slot create/drop rights. Replaced by activation credentials. | | Restart |
| `password` | string | empty | Secret reference. Replaced by activation credentials. | yes | Restart |
| `sslMode` | string | `prefer` | `disable`, `prefer` or `require`, as in the MySQL source and the stored-procedure reactions. TLS always verifies the certificate and host name; `prefer` falls back to plaintext only when the server refuses TLS, never after a failed handshake. | | Restart |
| `tlsCaPem` | string | none | Extra trusted CA certificates (PEM), at most 256 KiB and within `maxProtocolBytes`. | | Restart |
| `tlsClientCertificatePem` | string | none | Client certificate chain (PEM) for mutual TLS, at most 256 KiB and within `maxProtocolBytes`. Requires `tlsClientPrivateKeyPem` and an `sslMode` other than `disable`. | | Restart |
| `tlsClientPrivateKeyPem` | string | none | Private key (PEM: PKCS#8, PKCS#1 or SEC1) of `tlsClientCertificatePem`. | yes | Restart |
| `publication` | string | required | Must publish `insert, update, delete` and must not publish `truncate`. At most 63 bytes. | | unsupported |
| `tables` | array of strings | `[]` | `schema.table` (`public` may be omitted), each in the publication. Empty emits every publication table. | | unsupported |
| `tableKeys` | array | `[]` | `{"table": "schema.table", "keyColumns": ["a", "b"]}` for tables without a usable primary key. Columns nonempty and unique; the replica identity must carry them. | | unsupported |
| `slotOwnership` | string | `managed` | `managed` or `external`. See [Slots](#slots). | | unsupported |
| `slotName` | string | none | Required for `external`, rejected for `managed`. 1 to 63 lowercase letters, digits or underscores. | | unsupported |
| `startLsn` | string | none | Initial cursor such as `0/16B3748`, used only before the first checkpoint. When absent, streaming starts at the slot's confirmed position. Not allowed with `coordinatedSnapshot`. | | Restart before the first checkpoint, otherwise unsupported |
| `maxTransactionChanges` | integer | `100000` | ≥ 1. Whole-transaction outputs: a larger commit fails with `SourceTransactionError::Limit` without publishing a prefix, the slot retains WAL from it, and it replays whole after the limit grows. Change outputs: the most changes buffered before a commit streams its rows instead (never a failure). | | Restart (increase only) |
| `maxTransactionBytes` | integer | `67108864` | ≥ 1. Encoded transaction size (change outputs: the pgoutput size buffered before streaming), with the same behaviour as `maxTransactionChanges`. | | Restart (increase only) |
| `maxTransactionDurationMs` | integer | `300000` | ≥ 1. Assembly and publish deadline per transaction (change outputs: while buffering). | | Restart |
| `maxProtocolBytes` | integer | `16777216` | ≥ 64. Largest protocol message, catalog result or relation metadata. | | Restart |
| `ioTimeoutMs` | integer | `30000` | ≥ 1. Connect, catalog query, feedback write and start budget (bounded further by the host's start deadline). | | Restart |
| `feedbackIntervalMs` | integer | `10000` | ≥ 1. Standby status interval. Keep it below the server's `wal_sender_timeout` (60 s by default); a paused source relies on it to keep its session. | | Restart |
| `reconnectBudgetMs` | integer | `300000` | 0..=86400000. Total time to keep reconnecting with jittered exponential backoff (250 ms doubling to 30 s) after a transport failure. `0` disables reconnection. | | InPlace |
| `stoppedHistoryLimitBytes` | integer | `1073741824` (1 GiB) | ≥ 0. While every subscriber is stopped, the WAL the source's slot keeps behind the server's WAL end. Beyond it the source releases the oldest WAL it has handled; a subscriber that returns behind the release takes a new snapshot (AutoReset) or fails (Strict). While any subscriber runs, its position bounds the slot instead. See [DESIGN.md](DESIGN.md#stopped-subscribers). | | Restart |

Unknown fields are rejected, including the removed fields listed in
[Migrating from the previous configuration](#migrating-from-the-previous-configuration).

## Subscribers

Both factories serve any number of subscribers, which subscribe, stop, return
and unsubscribe while the source streams; none of these restarts the
walsender or affects the others.

- **Catch-up.** A returning persistent subscriber reads what it missed from a
  temporary copy of the source's slot (`pg_copy_logical_replication_slot`),
  on its own replication session. The source's stream is not rewound.
- **Stopped subscribers.** A stopped subscriber does not hold the slot while
  others run, so a subscriber stopped longer than its siblings take to move
  on returns to a new snapshot (AutoReset) or fails (Strict), alone. Use a
  durable QoS pipe for a query that must never miss changes while stopped.
  While every subscriber is stopped, `stoppedHistoryLimitBytes` bounds the
  WAL the slot keeps.
- **Binding.** Every configuration declares catch-up: with
  `coordinatedSnapshot` it requires the paired provider, without it the
  provider is optional and starts a new subscriber with the live stream. A
  persistent subscriber must bootstrap through the paired provider on the
  source's `bootstrap` input, or the graph refuses its edge when it binds
  (`CatchUpUnavailable`). A memory subscriber keeps no saved progress, so it
  is never refused.

## Slots

**Managed** (default). The source owns its slot. Its name is derived from the
graph and component identifiers: `drasi_<24 hex>_<32 hex>`, the first part
being this source's prefix. On first start, if no checkpoint exists and the
slot is absent, the source creates it. A coordinated provider creates its own
`<prefix>_<uuid>` slots with the same prefix and hands one over through the
committed cursor. Erasing removal drops every slot with this source's prefix in
the database, and refuses while any of them is active. A slot that disappears
after a checkpoint is never recreated: the source fails with
`PositionUnavailable`.

**External.** An operator creates `slotName` (a persistent `pgoutput` slot in
the configured database) and removes it. The source never creates or drops it,
including on erasing removal. Use external ownership when one slot must
outlive the source, or when the role cannot create slots.

```sql
SELECT pg_create_logical_replication_slot('drasi_orders', 'pgoutput');
```

## Server prerequisites

| Requirement | Why |
|---|---|
| PostgreSQL 13 or later (15 or later for coordinated snapshots) | `wal_status`, `max_slot_wal_keep_size`; snapshot export rules. Older servers are refused with an `Unsupported` error. |
| `wal_level = logical` | Logical decoding. |
| `max_replication_slots` and `max_wal_senders` with headroom | One slot and one sender per source, plus one slot and session per running snapshot. |
| A publication: `CREATE PUBLICATION drasi_orders FOR TABLE orders, order_lines WITH (publish = 'insert, update, delete');` | TRUNCATE is refused (decision D-9): it cannot be represented as row changes. A TRUNCATE of a selected table after `ALTER PUBLICATION` adds it fails the source with `Unsupported`. |
| A primary key, or a `tableKeys` entry whose columns the replica identity carries (`REPLICA IDENTITY FULL` or a `USING INDEX` identity) | Stable element identity. Tables without a usable key are rejected (decision D-10). |
| `max_slot_wal_keep_size = -1` (recommended) | A finite value is allowed (decision D-8); the source logs a warning, and if the slot falls behind and is invalidated (`wal_status = lost`) it fails with `PositionUnavailable`. |
| `wal_sender_timeout` above `feedbackIntervalMs` | Keeps idle and paused sessions alive. |

Monitor `pg_replication_slots` (`active`, `wal_status`, `safe_wal_size`, and
`pg_wal_lsn_diff(pg_current_wal_lsn(), confirmed_flush_lsn)`) for every source
slot: a stopped or stalled source retains WAL. A running source whose
selected tables are quiet commits progress records (after 30 seconds without
output), so its slot keeps up with a busy database once consumers commit
them.

## Updates

The factory and the live object assess updates field by field (see the Update
column). InPlace changes need a completed pause; Restart changes are applied
while stopped and take effect at the next start, which reopens replication at
the committed cursor and refuses a different server or database through the
binding check. Fields marked unsupported are part of what the committed cursor
is bound to: remove the source with erase and add it again, which rebuilds
downstream queries from a new snapshot. The source deliberately does not
claim a Recreate plan, because it cannot itself coordinate the downstream
rebuild a new binding needs.

## Removal and erase

Removal without erase keeps every slot. Removal with erase (dispose with
`StateIntent::Erase`) drops all managed slots of this source and is safe to
repeat. It authenticates with the activation credentials the host supplies to
the erasing dispose (or the configured `user` and `password`), so a source
removed after a process restart without starting can still drop its slots; it fails with `SlotActive` while another session uses one of them, so
stop every user first. External slots are never dropped; remove them yourself
when no longer needed, or they retain WAL indefinitely.

## Failures

| Error | Meaning | Action |
|---|---|---|
| `SchemaChanged` | A selected table's key columns, key column types or replica identity, the publication's operations or row filters, the slot, or the table set (for an all-tables publication) changed. Adding, dropping or retyping a **non-key** column is not a schema change (decision D-7). | Remove the source with erase and add it again. |
| `PositionUnavailable` | The slot is missing, invalidated, or no longer retains the committed cursor. | Remove with erase and re-add (a new snapshot), or restore the slot. |
| `Unsupported` | Server older than 13, publication missing or publishing TRUNCATE, a slot that is not a persistent `pgoutput` slot, or a runtime TRUNCATE of a selected table. | Fix the server or publication; after a TRUNCATE, remove with erase and re-add. |
| `SourceTransactionError::Limit` | Whole-transaction outputs: a commit exceeds `maxTransactionChanges` or `maxTransactionBytes`. | Raise the limit and restart; the commit replays whole. |
| `SlotActive` | Erase found an owned slot in use. | Stop the other session; retry. |

Transport failures (connection reset, timeouts, server shutdown and
connection SQLSTATEs, and a host name that does not resolve) reconnect within
`reconnectBudgetMs` in every mode.
Permanent failures never reconnect: the source reports them through `next`,
and the host stops it.

## Operations

- **Pause** stops reading and emitting at the next transaction boundary; an
  open transaction is assembled first and held. Feedback continues, so a pause
  longer than `wal_sender_timeout` keeps its session.
- **Stop** with `Drain` sends final feedback at the committed cursor and closes
  the protocol cleanly; `Abort` drops the connection. Both honour the host
  deadline and keep ownership if it expires.
- **Schema discovery** describes the selected publication tables with the
  labels the source emits (`table` in `public`, otherwise `schema.table`) and
  property types matching the emitted values (dates, times and JSON as
  strings).

## Migrating from the previous configuration

This is a breaking change with no automatic migration.

| Previous | Now |
|---|---|
| `settings: {connection: {...}, ...}` nested, whole object secret | Flat fields; only `password` is secret. |
| `connection.publication_name` | `publication` (no default; was `drasi_publication`) |
| `connection.slot_name` (default `drasi_slot`) | `slotOwnership` + `slotName`; managed slots are named by the source. |
| `connection.ssl_mode`, `table_keys[].key_columns` | `sslMode`, `tableKeys[].keyColumns` |
| `drasi.postgres/shared-changes`, `drasi.postgres/shared-transactions` and their shared bootstrap providers | `drasi.postgres/changes` or `drasi.postgres/transactions` with `drasi.postgres/coordinated-changes-bootstrap` or `drasi.postgres/coordinated-bootstrap`, which serve any number of subscribers |
| `start_lsn` (required) | `startLsn` (optional) |
| `transactions: {max_changes, max_bytes, max_duration_ms}` | `maxTransactionChanges`, `maxTransactionBytes`, `maxTransactionDurationMs` (defaults added) |
| `max_protocol_bytes`, `io_timeout_ms`, `feedback_interval_ms` (required) | camelCase, with defaults |
| `coordinated_snapshot` | `coordinatedSnapshot` |
| `auto_create_slot`, `start_from_slot` | Removed: managed slots are created when absent before the first checkpoint, and streaming starts at the slot's confirmed position unless `startLsn` is set. |
| `reconnect_attempts`, `reconnect_delay_ms` (rows only) | `reconnectBudgetMs`, every mode. |

Committed cursors from the previous release do not match the new binding (it
now covers only key columns) and are reported as `SchemaChanged`; remove and
re-add existing sources. Saved progress of the removed shared kinds is not
read, so their queries take a new snapshot once.
