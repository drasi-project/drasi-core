# RocksDB state store: configuration

`drasi-state-store-rocksdb` keeps a store's element, result, archive and output
indexes in RocksDB databases on local disk. Its `drasi.state-store/rocksdb`
provider is static only: a host registers `provider::plugin()`; it is not a
loadable library. The engine version and upgrade notes are in the
[README](README.md).

## Kinds

| Kind | Implementation | Configuration version | Role |
|---|---|---|---|
| `drasi.state-store/rocksdb` | `1` | `1` | state store |

## Fields

One flat object; unknown keys are refused and every field is optional. The
**Change** column gives each field's change mark
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)).

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `path` | string | `.` | state | Directory of the databases, relative to the host's storage directory for this provider. Nonempty, without `..` components, and relative when the host gives a storage directory. The location setting: DrasiLib fills it for a `temporary` store and refuses an author who writes it there |
| `enableArchive` | boolean | `false` | state | Keep the archive index that point-in-time (past-value) query functions read |
| `directIo` | boolean | `false` | runtime | Direct I/O for reads and flushes (suits SSDs) |
| `syncWrites` | boolean | `false` | runtime | Sync the write-ahead log before each commit returns, so acknowledged data survives an operating-system crash or power loss |
| `memoryBudgetBytes` | integer | the host's shared RocksDB budget | runtime | Cached blocks and memtable reservations of this provider, at least 1048576; half becomes the memtable budget |

## Example

```yaml
stateStores:
  main:
    kind: drasi.state-store/rocksdb
    config: {path: indexes, enableArchive: true, syncWrites: true}
  scratch:
    kind: drasi.state-store/rocksdb
    temporary: true
sources:
  orders:
    kind: drasi.source/sqlite-replay-transactions
    stateStore: main
    config: {path: data/shop.db, tables: [Order]}
continuousModels:
  late-orders:
    kind: drasi.continuous-model/query
    stateStore: main
    inputs: [orders]
    config: {query: "MATCH (o:Order) WHERE o.late RETURN o.id AS id"}
```

## Capabilities

| Kind | Provides | May provide | May require | Most concurrent requests |
|---|---|---|---|---|
| `drasi.state-store/rocksdb` | `indexedState`, `keyValueState`; `persistence` unless `temporary` | `persistence` | `stableComponentIds`; `temporaryStorage` when `temporary` | 16 |

A store keeps its data across a process restart, so it provides
`persistence`; with or without `syncWrites` it declares that one guarantee.
A `temporary` store is a new subdirectory of the instance's temporary
directory, removed at shutdown, and provides `indexedState` and `keyValueState`
but no `persistence`
([providers](../../../docs/reference/capabilities.md#providers)).
