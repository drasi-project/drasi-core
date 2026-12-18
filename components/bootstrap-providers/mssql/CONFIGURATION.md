# SQL Server bootstrap providers: configuration

`drasi-bootstrap-provider-mssql` supplies the starting state of a SQL Server source's
subscribers. The coordinated kind pairs with the
[`drasi.source/mssql-changes` source](../../sources/mssql/CONFIGURATION.md) and
takes no configuration; the standalone snapshot reads an explicit table list
once, read-only, with the connection options it shares with the source. What the providers do is in
the [README](README.md); the checklist they meet is the
[bootstrap provider standard](../STANDARD.md).

## Kinds

Every kind is implementation `1`, configuration version `1`.

| Kind | Configuration | Serves |
|---|---|---|
| `drasi.bootstrap-provider/mssql-coordinated` | none (`{}`) | A `drasi.source/mssql-changes` source: a returning subscriber's catch-up from the CDC change tables, and, when the source owns a `barrierTable`, a gap-free snapshot for a new subscriber |
| `drasi.bootstrap-provider/mssql-snapshot` | [fields below](#fields) | Any source: a read-only snapshot of explicit tables under SNAPSHOT isolation, with no CDC catalog reads, marker or watermark |

The source's coordinator opens the coordinated provider from the source's own
settings, tables, keys and `barrierTable`, and connects with the source's
activation credentials.

## Fields

`drasi.bootstrap-provider/mssql-snapshot` takes one flat object: the options
a snapshot shares with the SQL Server source
(`drasi_mssql_common::capture::definition::snapshot_options`, described in the
[source's settings table](../../sources/mssql/CONFIGURATION.md#settings)),
plus `labels` and `stopTimeoutMs`. Keys are camelCase, and a key outside the
table below is refused at that key. The served source and stream come from
the source whose `bootstrap` names the provider.

The **Change** column says what changing the field means: `state` (the
starting state no longer applies), `runtime` (the provider is built again),
`live` (applied in place)
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)).

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `host` | string | `localhost` | runtime | Server host name or address |
| `port` | integer | `1433` | runtime | TCP port, `1..=65535` |
| `database` | string | required | state | Database to read |
| `user` | string | none | runtime | SQL authentication login |
| `password` | secret string | none | runtime | SQL authentication password, a secret reference |
| `encryption` | `required`, `loginOnly`, `disabled` | `required` | runtime | `required` encrypts the session and verifies the server certificate; the others log a warning |
| `trustServerCertificate` | boolean | `false` | runtime | Skip server certificate validation (testing only); excludes `tlsCaPem` |
| `tlsCaPem` | PEM string | none | runtime | CA certificates trusted in addition to the system roots |
| `hostNameInCertificate` | string | `host` | runtime | Host name expected in the server certificate |
| `tables` | array of strings | `[]` | state | Tables to read, as `table` or `schema.table`, bracket-quoting other names. The snapshot requires a nonempty list |
| `tableKeys` | array of `{table, keyColumns}` | `[]` | state | Keys for tables without a primary key |
| `labels` | array of strings | `[]` | state | Upper bound on the tables read; empty reads all of `tables`. Each query's labels narrow it further |
| `maxRows` | integer | `10000` | live | Rows queued, and rows per cursor `FETCH`, `1..=1000000`; not a bound on the snapshot's size |
| `maxBytes` | integer | `67108864` | live | Serialized record bytes queued, `1024..=268435456`; one record must fit |
| `connectTimeoutMs` | integer | `15000` | runtime | Deadline for TCP, TLS and login, `1..=3600000` |
| `commandTimeoutMs` | integer | `30000` | runtime | Deadline for each round trip, `1..=3600000` |
| `stopTimeoutMs` | integer | `30000` | runtime | How long `stop` waits for snapshot cleanup, `1..=3600000` |

The source's own settings (`startPosition`, `pollIntervalMs`,
`reconnectBudgetMs`, `serverTimeZone` and `barrierTable`) are refused: a
read-only snapshot neither starts anywhere, polls, reconnects, converts CDC
commit times nor writes markers.

The snapshot has no activation credentials, so `user` and `password` are
required. A configuration without them, without `tables`, or with a
source-only setting is refused when the graph asks for the provider's
description, before any connection; the refusal names the setting where one
is written.

## Example

```yaml
secretStores:
  vault: {kind: drasi.secret-store/file, config: {path: ./secrets.json}}
sources:
  orders:
    kind: drasi.source/mssql-changes
    bootstrap: {provider: orders-snapshot}
    config: {host: sql.internal, database: shop, user: drasi_cdc, password: "${secret:MSSQL_PASSWORD}", tables: [dbo.Orders]}
bootstrapProviders:
  orders-snapshot:
    kind: drasi.bootstrap-provider/mssql-snapshot
    config:
      host: sql.internal
      database: shop
      user: drasi_reader
      password: "${secret:MSSQL_PASSWORD}"
      tables: [dbo.Orders]
```

The coordinated provider is named on its source the same way, with no
`config`: `bootstrapProviders: {orders-bootstrap: {kind:
drasi.bootstrap-provider/mssql-coordinated}}`.

## Capabilities

| Kind | Completion | Pairing protocol | Source progress | Namespace |
|---|---|---|---|---|
| `drasi.bootstrap-provider/mssql-coordinated` | durable | `drasi.protocol.mssql.coordinated-changes` | the subscriber's | served source |
| `drasi.bootstrap-provider/mssql-snapshot` | quiescent | none | none | served source |

`mssql-snapshot` declares independent state: opening it is a read-only point
in time that initializes neither the source nor the subscriber, so the Host
also offers its output as an independent read.

The graph refuses the coordinated provider on a source that does not declare
its protocol, when the provider's edge binds. Every provider reads only the
tables whose label (the table name) the requesting query declares.
