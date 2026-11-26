# SQLite Bootstrap Provider

## Overview

`drasi-bootstrap-sqlite` provides initial snapshot loading for the legacy
SQLite Source plugin through the Source-plugin callback. ComputationGraph file
snapshots use the standard
[`drasi-computation-bootstrap-sqlite`](../../computation-plugins/bootstrappers/sqlite)
plugin (`drasi.sqlite/file-bootstrap`).

Key capabilities:

- file-backed SQLite snapshot loading
- optional table allow-list
- table key override support for stable element IDs
- automatic primary-key detection and physical-rowid fallback

## Remaining Source-plugin usage

```rust
use drasi_bootstrap_sqlite::{SqliteBootstrapProvider, TableKeyConfig};

let bootstrap = SqliteBootstrapProvider::builder()
    .with_path("data/example.db")
    .with_tables(vec!["sensors".to_string()])
    .with_table_keys(vec![TableKeyConfig {
        table: "sensors".to_string(),
        key_columns: vec!["id".to_string()],
    }])
    .build();
```

Attach the provider in `SqliteSource::builder(...).with_bootstrap_provider(bootstrap)`.

### Source-plugin configuration

| Property | Type | Default | Description |
|----------|------|---------|-------------|
| `path` | `String?` | `null` | SQLite file path. Omit for in-memory (bootstrap will be skipped) |
| `tables` | `Vec<String>?` | `null` | Optional table allow-list. `null` means all user tables |
| `tableKeys` | `Vec<TableKeyConfig>` | `[]` | Manual primary key configuration |

### Source-plugin TableKeyConfig

| Field | Type | Description |
|-------|------|-------------|
| `table` | `String` | Table name |
| `keyColumns` | `Vec<String>` | Column names to use as primary key |

### Source-plugin behavior

- For file-backed databases, the provider opens a read-only connection and streams table rows.
- For in-memory databases, bootstrap is skipped (no independent snapshot connection exists).
- Labels map directly to table names.
- Element IDs use configured keys first, then detected PK columns.

## Testing

```bash
cargo test
cargo clippy --all-targets -- -D warnings
```

The standard SQLite bootstrap plugin's file factory is exercised with two
ordinary hosted queries sharing one SQLite source plugin in
`lib-integration-tests/tests/sqlite_host.rs`, on both Tokio runtime flavors.
Those cases cover primary/composite/custom keys, physical rowids, empty input,
live rekeys and deletions without persistent query storage.
