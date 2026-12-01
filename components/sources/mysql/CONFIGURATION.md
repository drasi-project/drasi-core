# MySQL source: configuration

Every factory takes one flat camelCase object. The shared fields below are
also accepted by the MySQL bootstrap providers
([`drasi-bootstrap-mysql`](../../bootstrappers/mysql)), which add
`source` and `stream`. Unknown fields are rejected. Design: [DESIGN.md](DESIGN.md).

```json
{"stream": "orders", "database": "shop", "user": "drasi",
 "password": {"secret": "mysql-password"}, "sslMode": "require",
 "tables": ["orders"], "startFrom": "position",
 "startBinlogFile": "binlog.000042", "startBinlogPosition": 4}
```

## Factories and mode fields

| Field | Type | Default | Factories | Update |
|---|---|---|---|---|
| `stream` | string, required | | all | unsupported |
| `retention` | `server` \| `untilProcessed` | `server` | tracked: `transactions` | unsupported |

The source's progress is its own port view, which the graph keeps from the
progress its subscribers save: it resumes after the oldest position its running
subscribers saved, numbers its changes above the view's reserved floor, and
serves any number of subscribers. The optional `source_progress` binding names the
IndexBackend resource that keeps the view across a crash. `transactions`
declares a durable requirement on it: bind storage that declares durability
(persistent indexes); volatile or undeclared storage is refused at binding,
before the source starts, as an `Incompatible` failure on the source node.

`transactions` requires `startFrom` `position` or `snapshot`, and only
`transactions` accepts `snapshot`. Positional factories require explicit
`@N` `tableKeys`.

With `startFrom: snapshot`, each subscriber takes its own coordinated
snapshot, also while the source streams, and a returning subscriber catches
up from the position it saved through a second binlog reader. The source
requires its paired provider (`drasi.mysql/coordinated-bootstrap`) on its
`bootstrap` input, and each query bootstraps through the source. A stopped
subscriber does not hold the server's binlog: keep the binlogs long enough
for the longest planned stop (`binlog_expire_logs_seconds`, 30 days by
default), or the returning subscriber resets (`recovery: auto_reset`) or fails
(`strict`) alone. The server's expiry is also the limit while every
subscriber is stopped: the source has no history-limit setting of its own and
never purges logs.

With `startFrom: position`, a new subscriber takes no snapshot and starts
with the live stream, and a returning subscriber catches up the same way,
through a second binlog reader from the position it saved. The source
declares the `drasi.mysql/coordinated-bootstrap` protocol without requiring
it: connect that provider to the source's `bootstrap` input and give durable
queries `bootstrap: true`, or the graph refuses them when their edge binds
(`CatchUpUnavailable`). A subscriber that saved no position yet resets or
fails when it returns.

## Settings

| Field | Type | Default | Range | Secret | Update |
|---|---|---|---|---|---|
| `host` | string | `localhost` | | | restart |
| `port` | integer | `3306` | 1..65535 | | restart |
| `database` | string, required | | 1-64 chars, any identifier | | unsupported |
| `user` | string, required | | | | restart |
| `password` | string | `""` | no NUL | yes | restart |
| `sslMode` | `disable`, `prefer`, `require` | `prefer` | see [TLS](#tls) | | restart |
| `tlsVerify` | `full`, `chain`, `none` | `full` | see [TLS](#tls) | | restart |
| `tlsCaPem` | PEM | none | ≤ 256 KiB and `maxProtocolBytes` | | restart |
| `tlsClientCertificatePem` | PEM | none | with `tlsClientPrivateKeyPem`; ≤ 256 KiB; an `sslMode` other than `disable`. Formerly `tlsClientCertPem` (still accepted) | | restart |
| `tlsClientPrivateKeyPem` | PEM (PKCS#8, PKCS#1 or SEC1) | none | with `tlsClientCertificatePem`; ≤ 256 KiB. Formerly `tlsClientKeyPem` (still accepted) | yes | restart |
| `serverId` | integer | derived from the component ID | 1..2^32-1, unique among replicas | | restart |
| `heartbeatIntervalMs` | integer | `30000` | ≥ 1 | | restart |
| `tables` | array of names | `[]` (all supported base tables) | distinct, 1-64 chars | | unsupported |
| `tableKeys` | `[{table, keyColumns}]` (`key_columns` is accepted as an alias) | `[]` | | | unsupported |
| `startFrom` | `end`, `beginning`, `gtid`, `position`, `snapshot` | `end` | | | restart (untracked, or before the first checkpoint) |
| `startGtidSet` | string | none | `startFrom: gtid` | | as `startFrom` |
| `startBinlogFile` / `startBinlogPosition` | string / integer | none | `startFrom: position`, position ≥ 4 | | as `startFrom` |
| `snapshotLockTimeoutMs` | integer | `10000` | ≥ 1 | | restart |
| `maxTransactionChanges` | integer | `100000` | ≥ 1 | | restart (grow only) |
| `maxTransactionBytes` | integer | `67108864` | ≥ 1 | | restart (grow only) |
| `maxTransactionDurationMs` | integer | `300000` | ≥ 1 | | restart |
| `maxProtocolBytes` | integer | `16777216` | ≥ 256; also bounds the pause buffer | | restart |
| `ioTimeoutMs` | integer | `30000` | ≥ 1 | | restart |
| `reconnectBudgetMs` | integer | `300000` | 0..86400000; 0 disables | | in place |

### TLS

`sslMode` has the same values as in the PostgreSQL source and the
stored-procedure sinks: `disable` (plaintext), `prefer` (TLS when the server
offers it, plaintext otherwise) and `require` (TLS; a server that does not
offer it is refused). A TLS connection checks the server certificate as
`tlsVerify` says: `full` (the default) checks the chain against the system
roots plus `tlsCaPem`, and the host name; `chain` checks only the chain;
`none` checks nothing (encryption without authentication). So `require`
without `tlsVerify` always verifies the chain and the host name, with or
without `tlsCaPem`. `chain` and `none` log a warning.

A MySQL server's auto-generated certificate is signed by its own CA and
names no host, so the default `tlsVerify: full` refuses it: give the server a
certificate for its host name, or give its CA in `tlsCaPem` and set
`tlsVerify: chain`.

The earlier values are refused: use `disable` for `disabled`, `prefer` with
`tlsVerify: none` for `if_available`, `require` with `tlsVerify: none` for the
earlier `require`, `require` with `tlsVerify: chain` for `require_verify_ca`,
and `require` for `require_verify_full`.

An empty `tables` selection skips (with a warning) tables it cannot capture:
unsupported column types or character sets, no usable key, prefix primary
keys, and non-InnoDB tables for transaction output or snapshots. An explicit
selection fails instead.

## Server prerequisites

- MySQL 8.0.20 or newer (positional factories: 5.7.9). **MariaDB is not
  supported** and is rejected at the handshake.
- `log_bin` on, `binlog_format=ROW`, `binlog_row_image=FULL`,
  `binlog_checksum=CRC32`, and (except positional) `binlog_row_metadata=FULL`.
- `gtid_mode` is optional; it is used only for `startFrom: gtid`.
- `retention: untilProcessed` needs automatic expiry disabled
  (`binlog_expire_logs_seconds=0`, `expire_logs_days=0`, or
  `binlog_expire_logs_auto_purge=OFF`).
- Privileges: `REPLICATION SLAVE`, `REPLICATION CLIENT` and `SELECT` on the
  captured tables (catalog via `information_schema`). Coordinated bootstrap
  additionally needs `RELOAD` (FTWRL) and `performance_schema` connection
  attributes for its session cleanup.
- No `net_write_timeout` tuning is needed for long pauses: the source drains
  the socket while paused and reopens after a deliberate close.

## Credentials

`password` and `tlsClientPrivateKeyPem` must be secret references in host
definitions. With activation credentials the host supplies user and password
per activation (context: `host`, `port`); `password` may then be omitted.

## Updates

In place after a completed pause: `reconnectBudgetMs`. At Stop: connection,
credentials, TLS, `serverId`, `heartbeatIntervalMs`, `snapshotLockTimeoutMs`,
timeouts and limits (transaction limits may only grow). Start fields: restart
for untracked factories, or for tracked ones before the first checkpoint;
switching to or from `snapshot` is unsupported. Unsupported (remove with
erase and add again): `stream`, `database`, `tables`, `tableKeys`,
`retention`.

## Removal and erase

The source owns no server-side state. Erase is an idempotent no-op that
refuses while running. Binlogs are never purged by the source.

## Failures

| Failure | Meaning | Action |
|---|---|---|
| `SourceFailure::SchemaChanged` | A selected table was dropped/renamed/truncated, its keys or key types changed, a table joined a tracked database-wide selection, or the committed cursor has another binding (including every cursor written before binding v2) | Remove with erase and add again (new snapshot) |
| `SourceFailure::PositionUnavailable` | The resume binlog is purged, or the dump was refused (error 1236, also a duplicate `serverId`) | Restore history or re-create the source; make `serverId` unique |
| `SourceFailure::Unsupported` | Server settings, version, a different `@@server_uuid` after reconnect, statement-based DML on a selected table | Fix the server or configuration |
| "reconnect budget exhausted" | Transport failures outlasted `reconnectBudgetMs` | Check connectivity; Stop and Start |

## Operations

- Logs carry the component ID: "is streaming", "is reconnecting", "failed",
  skipped tables, adopted schema changes, pause buffer overflow.
- After a schema migration that only adds or changes non-key columns, nothing
  is needed. Key changes require erase and re-add.
- A failover to another server needs a new source (no GTID cursors).

## Migrating from the previous configuration

| Previous (`settings.*`) | Now |
|---|---|
| `settings` object (secret) | flat top-level fields; only `password` is secret |
| `connection.host/port/database/user/password` | `host`, `port`, `database`, `user`, `password` |
| `connection.ssl_mode`, `tls_ca_pem` | `sslMode`, `tlsCaPem` |
| `connection.server_id` (required) | `serverId` (optional) |
| `connection.heartbeat_interval_ms` | `heartbeatIntervalMs` |
| `table_keys: [{table, key_columns}]` | `tableKeys: [{table, keyColumns}]` |
| `start: {mode: end \| start \| gtid \| position \| snapshot}` | `startFrom: end \| beginning \| gtid \| position \| snapshot` with `startGtidSet`, `startBinlogFile`, `startBinlogPosition`, `snapshotLockTimeoutMs` |
| `output` | implied by the factory |
| `replay: server \| until_processed \| null` | `retention: server \| untilProcessed` (tracked factories only) |
| `transactions.max_changes/max_bytes/max_duration_ms` | `maxTransactionChanges`, `maxTransactionBytes`, `maxTransactionDurationMs` |
| `max_protocol_bytes`, `io_timeout_ms` | `maxProtocolBytes`, `ioTimeoutMs` |
| (none) | `reconnectBudgetMs`, `tlsClientCertificatePem`, `tlsClientPrivateKeyPem` |

Existing committed cursors use binding v1 and fail with `SchemaChanged`;
re-create those sources.

The shared kinds are removed: use `drasi.mysql/transactions` with
`drasi.mysql/coordinated-bootstrap` instead of
`drasi.mysql/shared-transactions`, and `drasi.mysql/changes` or
`drasi.mysql/positional-changes` instead of `drasi.mysql/shared-changes` or
`drasi.mysql/shared-positional-changes`. Every factory serves any number of
subscribers. Saved progress of the removed kinds is not read, so their
queries take a new snapshot once.
