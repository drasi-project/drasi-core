# RocksDB state store

`drasi-state-store-rocksdb` keeps the state of the components bound to a
`drasi.state-store/rocksdb` store in RocksDB databases on local disk: the
element, result, archive and future indexes of queries and stateful continuous
models, their checkpoints, outbox and live result rows, and the key-value state
the Host serves from the store. A host links it with `provider::plugin()` (or
`provider::plugin_with(budget)` to share a memory budget it owns); it is not a
loadable library. Its fields and an example are in
[CONFIGURATION.md](CONFIGURATION.md).

## Where the data lives

`path` is resolved against the host's storage directory for the store; a
`temporary` store gets a new subdirectory of the instance's temporary
directory instead. Under that root each component of each graph owns one
database directory, named by its storage key (`StorageScope::component_key`
of the `computation` namespace and the graph ID). On Windows, keys longer
than 90 bytes are hashed with SHA-256 into `.h/` to leave room for RocksDB
filenames within the Win32 path limit. Other platforms hash keys longer than
255 bytes into `.drasi-long-identifiers-v1/`. The root's owner manifest,
`.drasi-owner-manifest-v1`, records the owner of each hashed directory before
its database is created. The marker `.drasi-rocksdb-identity-format` records
the root's format, and every database records its scope and owner: a root or
database written in another format, or opened for another owner, is refused.

A process opens each directory once and shares the database among all its
users; the last user's drop closes it. A commit is one RocksDB transaction
over all of a component's column families. Each operation of a component's
bundle runs in the bundle's cleanup scope (`drasi_core::graph::BlockingScope`),
so work whose caller stopped waiting stays owned until it ends; stopping the
component awaits that work and rolls back an uncommitted transaction.

## What survives which failure

| Settings | Committed data survives | The store provides |
|---|---|---|
| default | a restart of the Drasi process | `indexedState`, `keyValueState`, `persistence` |
| `syncWrites: true` | also an operating-system crash or power loss: the write-ahead log is synced before a commit returns | `indexedState`, `keyValueState`, `persistence` |
| `temporary: true` | nothing: the directory is removed at shutdown | `indexedState`, `keyValueState` |

No setting survives losing the disk itself. `syncWrites` does not add a
capability: the store declares the one guarantee, surviving a process restart,
either way.

## Memory

Every database of a store shares one block cache and one write-buffer
manager, charged to the same capacity, so memtables compete with cached blocks
instead of adding to them. Stores without their own `memoryBudgetBytes` share
the factory's budget (`RocksDbMemoryBudget`; 256 MiB by default, half of it
for memtables).

## Pruning and erasure

The store lists and erases its owners for DrasiLib's orphan pruning:

- `inventory` reads the root's directories and lists each database of the
  `computation` namespace by graph and component, the hashed ones through the
  manifest. Databases of another namespace in the same root are another
  provider's and are not listed; a directory that names no owner (including a
  hashed one the manifest does not know) is reported unmapped and never
  pruned.
- `erase_owner` deletes one database directory and its manifest entry. It is
  idempotent, and it refuses a database open in this process; one that is
  closing is erased once it has closed.

## Engine and upgrades

The crate uses the `rocksdb` 0.24 bindings and RocksDB 10.4.2, built with the
default C++ compiler. Before upgrading the engine, stop every user of the
databases and back up each root. Compatibility with databases written by
RocksDB 8.10.0 is not covered by regression tests, and opening a database with
an older engine after a newer one has written it is not supported: to roll
back, restore the backup together with the earlier binaries.

## Validation

```sh
cargo test --locked -p drasi-state-store-rocksdb
cargo clippy --locked -p drasi-state-store-rocksdb --all-targets -- -D warnings
```
