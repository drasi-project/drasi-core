# RocksDB state store

This backend uses `rocksdb` 0.24 and RocksDB 10.4.2. The upgrade from
`rocksdb` 0.22 / RocksDB 8.10.0 includes upstream GCC 15 support, avoiding
missing standard integer declarations when building with modern Linux compilers,
including the Ubuntu 26.04 GitHub Actions image. Builds use the default C++
compiler; no forced include flags or patches to Cargo registry sources are needed.
The Rust bindings require Rust 1.85 or newer.

The `drasi.state-store/rocksdb` provider's fields, defaults and an example are in
[CONFIGURATION.md](CONFIGURATION.md).

## Persistent data and rollback

Before upgrading, stop all users of the database and back up each query's entire
database directory. Keep the backup until the upgraded application has been
validated.

The existing index and persistence tests cover Drasi behavior on the current
engine. Cross-version compatibility with databases written by RocksDB
8.10.0 is not covered by regression tests.

In-place downgrade after opening or writing a database with the new engine is
**not supported**. This is a conservative support policy, not a claim that every
new file is unreadable by the old engine. To roll back, restore the pre-upgrade
backup and the previous application version together. Do not point the old
application at the upgraded database.

No Drasi key/value codec or explicit point-lookup, cache, and memory-budget
settings are intentionally changed by this dependency upgrade. Engine
defaults can still change.

## Durability

The `drasi.state-store/rocksdb` provider (`provider::plugin()`) declares
`indexedState` and `keyValueState`, and process-restart survival by default,
so a store also provides `persistence` (a `temporary` store, removed at
shutdown, keeps both storage services but provides no `persistence`). With `syncWrites: true`
(`RocksIndexOptions::with_sync_writes(true)`), every computation commit and
standalone write syncs the write-ahead log before returning; the provider
still declares one `persistence`, survival of a process restart. Neither
setting survives losing the storage itself.

## Validation

```sh
c++ --version
cargo test -p drasi-state-store-rocksdb
cargo clippy -p drasi-state-store-rocksdb --all-targets -- -D warnings
```

The existing workspace test job includes the RocksDB index tests. The downstream
server must also update its lockfile to the newly published `drasi-state-store-rocksdb`
release and rerun its locked dependency validation and release rehearsal.
