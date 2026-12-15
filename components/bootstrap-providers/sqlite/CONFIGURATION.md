# SQLite bootstrap providers: configuration

`drasi-bootstrap-provider-sqlite` supplies the starting state of a SQLite source's
subscribers. The coordinated kind pairs with a
[`drasi.source/sqlite-replay-transactions` source](../../sources/sqlite/CONFIGURATION.md)
and takes no configuration; the file snapshot reads a database file once,
read-only, with the same `path`, `tables` and `tableKeys` as the source. What
the providers do is in the [README](README.md); the checklist they meet is
the [bootstrap provider standard](../STANDARD.md).

## Kinds

Every kind is implementation `1`, configuration version `1`.

| Kind | Configuration | Serves |
|---|---|---|
| `drasi.bootstrap-provider/sqlite-coordinated` | none (`{}`) | A `drasi.source/sqlite-replay-transactions` source with `coordinatedSnapshot: true`: each subscriber's snapshot at the journal head, or its catch-up from the journal |
| `drasi.bootstrap-provider/sqlite-snapshot` | [fields below](#fields) | Any SQLite source, or a query reading one: one consistent read transaction over the file, with no watermark or handover state |

The source's coordinator opens the coordinated provider from the source's own
path, tables, keys and stream. Live writers must stay quiescent while a file
snapshot is read: it establishes no replay boundary.

## Fields

`drasi.bootstrap-provider/sqlite-snapshot` takes one flat object. Keys are camelCase and unknown
keys, including `source`, `stream` and a nested `settings` object, are
refused. The served source and stream come from the source whose `bootstrap`
names the provider, or the single source a query reads when the provider is
the query's own.

The **Change** column says what changing the field means: `state` (the
starting state no longer applies), `runtime` (the provider is built again)
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)).

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `path` | string | required | state | Database file, opened read-only; it must exist |
| `tables` | array of strings | `[]` (every regular table) | state | Tables to read. Must equal the served source's selection; a query's labels narrow it |
| `tableKeys` | array of `{table, keyColumns}` | `[]` | state | Explicit keys. Must equal the served source's keys |
| `maxTables` | integer | `1024` | runtime | Most tables read, at least 1 |
| `maxBytes` | integer | `16777216` | runtime | Bound on schema metadata and on each emitted row, in bytes, `1..=2147483647` |
| `maxDurationMs` | integer | `300000` | runtime | Deadline for the whole snapshot, and SQLite's busy timeout, `1..=2147483647` |
| `outputCapacity` | integer | `16` | runtime | Rows buffered ahead of the subscriber, at least 1 |
| `shutdownTimeoutMs` | integer | `10000` | runtime | Bound on stopping the snapshot worker, at least 1 |

The snapshot declares its element identities from `tables` and `tableKeys`.
The graph refuses its edge when the served source declares other identities
(another selection, or keys against rowids).

## Example

```yaml
sources:
  sensors:
    kind: drasi.source/sqlite-changes
    bootstrap: {provider: sensors-snapshot}
    config: {path: data/example.db, tables: [sensors]}
bootstrapProviders:
  sensors-snapshot:
    kind: drasi.bootstrap-provider/sqlite-snapshot
    config: {path: data/example.db, tables: [sensors]}
```

The coordinated provider is named on its source with no `config`:

```yaml
stateStores:
  main: {kind: drasi.state-store/rocksdb, config: {path: indexes}}
sources:
  sensors:
    kind: drasi.source/sqlite-replay-transactions
    stateStore: main
    bootstrap: {provider: sensors-bootstrap}
    config: {path: data/example.db, tables: [sensors], coordinatedSnapshot: true}
bootstrapProviders:
  sensors-bootstrap: {kind: drasi.bootstrap-provider/sqlite-coordinated}
```

## Capabilities

| Kind | Completion | Pairing protocol | Source progress | Namespace | Element identity |
|---|---|---|---|---|---|
| `drasi.bootstrap-provider/sqlite-coordinated` | durable | `drasi.protocol.sqlite.coordinated-snapshot` | the subscriber's | served source | none declared |
| `drasi.bootstrap-provider/sqlite-snapshot` | quiescent | none | none; an independent read-only point in time | served source | declared from `tables` and `tableKeys` |

The graph refuses the coordinated provider on any other source, and an
unpaired provider on a coordinated source, when the provider's edge binds.
Every provider reads only the tables whose label (the table name) the
requesting query declares.
