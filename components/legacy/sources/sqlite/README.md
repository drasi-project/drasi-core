# SQLite Source

This crate is the legacy SQLite Source plugin described below. The ComputationGraph
SQLite source is the standard plugin
[`drasi-computation-source-sqlite`](../../computation-plugins/sources/sqlite/README.md);
link it statically with `drasi_computation_source_sqlite::plugin()` or load its
library dynamically, and write through its REST API.

## Overview

`drasi-source-sqlite` is a protocol/local source that owns an embedded SQLite connection and emits Drasi `SourceChange` events for row-level `INSERT`, `UPDATE`, and `DELETE` activity.

Key capabilities:

- Real-time CDC using `rusqlite` `preupdate_hook`
- Transaction-aware dispatch (`commit_hook` flush, `rollback_hook` discard)
- Savepoint-aware buffering for partial rollback support
- Optional table filtering and explicit table key configuration
- Optional REST API for table CRUD and transactional batch operations
- Works with file-backed and in-memory SQLite databases

## Quick Start

```rust
use drasi_source_sqlite::{SqliteSource, TableKeyConfig, RestApiConfig};

let source = SqliteSource::builder("sqlite-source")
    .with_path("data/example.db")
    .with_table_keys(vec![TableKeyConfig {
        table: "sensors".to_string(),
        key_columns: vec!["id".to_string()],
    }])
    .with_rest_api(RestApiConfig {
        host: "127.0.0.1".to_string(),
        port: 9100,
    })
    .build()?;
```

## SQL Handle API

Use `source.handle()` to execute statements through the source-owned SQLite connection:

```rust
let handle = source.handle();
handle.execute("CREATE TABLE sensors(id INTEGER PRIMARY KEY, name TEXT, temp REAL)").await?;
handle.execute("INSERT INTO sensors(id, name, temp) VALUES (1, 'sensor-a', 31.5)").await?;

handle.transaction(|tx| async move {
    tx.execute("INSERT INTO sensors(id, name, temp) VALUES (2, 'sensor-b', 30.0)").await?;
    tx.execute("UPDATE sensors SET temp = 32.1 WHERE id = 1").await?;
    Ok(())
}).await?;
```

## REST API (Optional)

When `with_rest_api()` is configured:

- `GET /health`
- `GET /api/tables`
- `GET /api/tables/{table}`
- `GET /api/tables/{table}/{id}`
- `POST /api/tables/{table}`
- `PUT /api/tables/{table}/{id}`
- `DELETE /api/tables/{table}/{id}`
- `POST /api/batch` (single SQLite transaction for all operations)

## Configuration Options

| Property | Type | Default | Description |
|----------|------|---------|-------------|
| `path` | `String?` | `null` | SQLite file path. Omit for in-memory database |
| `tables` | `Vec<String>?` | `null` | Optional table allow-list. `null` means all user tables |
| `tableKeys` | `Vec<TableKeyConfig>` | `[]` | Manual primary key configuration (see below) |
| `restApi` | `RestApiConfig?` | `null` | Optional REST API configuration |

### TableKeyConfig

| Field | Type | Description |
|-------|------|-------------|
| `table` | `String` | Table name |
| `keyColumns` | `Vec<String>` | Column names to use as primary key |

Configured table keys override automatically detected primary keys from `PRAGMA table_info`. If no configured or detected keys exist, `rowid` is used as the fallback for streaming events.

### RestApiConfig

| Field | Type | Default | Description |
|-------|------|---------|-------------|
| `host` | `String` | `"0.0.0.0"` | Address to bind |
| `port` | `u16` | `8080` | Port to bind |

## Stop and Restart

Start registers the database worker before submitting it to Tokio's blocking
pool, waits for the connection/hooks to initialize, and binds any REST listener
before reporting Running. Startup errors retain their SQLite/I/O cause and any
remaining workers until cleanup. `bound_rest_address()` reports the actual
listener address, including an operating-system-selected port when configured
with port zero.

Stop closes public command admission and new HTTP work, then joins existing REST
requests, the database worker and queued change dispatch, in that order. Each
worker join has a five-second bound without aborting its in-flight work. Timeout
or cancellation retains ownership and blocks restart; call stop again to finish
cleanup. Completed cleanup clears old channel subscribers and position filters.
Healthy duplicate starts and repeated stops remain harmless.

REST work and transaction handles are bound to the database worker that accepted
them. A transaction continuation from an earlier run cannot write to a
replacement connection. The ordinary source handle remains reusable after a
successful restart.

## Testing

From this crate directory:

```bash
cargo test
cargo clippy --all-targets -- -D warnings
```

The default integration tests validate:

- handle-driven INSERT/UPDATE/DELETE flow
- REST CRUD and transactional batch behavior
- bootstrap change delivery
- multi-table query routing

The current-thread lifecycle cases cover typed startup failures, cancelled
startup/cleanup, a panicked worker, a real write held by another SQLite
transaction, a partially submitted HTTP body, late pipelined requests and three
database/REST restart cycles. The HTTP case waits for `100 Continue` before
stopping, proving that a real request is awaiting its body. Timeout cases check
the actual five-second threshold, then complete and verify the accepted work.

## Limitations

- CDC only captures writes executed through the source-owned connection.
- DDL (`CREATE/ALTER/DROP TABLE`) is not emitted as `SourceChange`.
- BLOB values are emitted as base64-encoded strings.
- These lifecycle guarantees do not provide durable event replay or
  whole-transaction visibility in downstream queries.
- The existing transaction helpers are not isolated concurrent sessions.
  Callers must serialize transaction use; cancellation/escaped transaction
  handles still need stronger scoped-transaction handling.
- The current commit hook publishes buffered changes before SQLite has finished
  committing. Failed-commit publication remains a transaction-boundary gap, not
  a guarantee supplied by worker ownership.

## Troubleshooting

- `source ... is not running`: call `core.start()` before using `SqliteSourceHandle`.
- no events after writes: verify writes go through the source handle or REST API, not an external SQLite connection.
- REST 400 responses: table/column identifiers failed validation.
