# MySQL bootstrap providers: configuration

`drasi-bootstrap-provider-mysql` supplies the starting state of a MySQL source's
subscribers. The coordinated kind pairs with a
[`drasi.source/mysql-transactions` source](../../sources/mysql/CONFIGURATION.md)
and takes no configuration; the standalone snapshot reads an explicit table
list once in a repeatable-read transaction, with the source's own settings.
What the providers do is in the [README](README.md); the checklist they meet
is the [bootstrap provider standard](../STANDARD.md).

## Kinds

Every kind is implementation `1`, configuration version `1`.

| Kind | Configuration | Serves |
|---|---|---|
| `drasi.bootstrap-provider/mysql-coordinated` | none (`{}`) | A `drasi.source/mysql-transactions` source: each subscriber's coordinated snapshot (`startFrom: snapshot`), or its catch-up from the position it saved |
| `drasi.bootstrap-provider/mysql-snapshot` | [fields below](#fields) | Any source: a repeatable-read snapshot of explicit tables, with no global read lock, binlog query, replication registration or watermark |

The source's coordinator opens the coordinated provider from the source's own
identity, stream, server ID, tables, keys and retention, and connects with the
source's activation credentials.

## Fields

`drasi.bootstrap-provider/mysql-snapshot` takes one flat object: the MySQL source's settings
(`drasi_mysql_common::capture::definition`, described in the
[source's settings table](../../sources/mysql/CONFIGURATION.md#settings)) plus
`labels`. Keys are camelCase and unknown keys are refused. The served source,
whose element identities and server ID the snapshot uses, and its stream come
from the source whose `bootstrap` names the provider.

The **Change** column says what changing the field means: `state` (the
starting state no longer applies), `runtime` (the provider is built again),
`live` (applied in place)
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)).

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `host` | string | `localhost` | runtime | Server host name or address |
| `port` | integer | `3306` | runtime | Server port, `1..=65535` |
| `database` | string | required | state | Database (schema) to read |
| `user` | string | required | runtime | Login user; `SELECT` on the tables suffices |
| `password` | secret string | none | runtime | Login password, a secret reference |
| `sslMode` | `disable`, `prefer`, `require` | `require`; `prefer` for `localhost` or a loopback address | runtime | As in the source |
| `tlsVerify` | `full`, `chain`, `none` | `full` | runtime | How a TLS connection checks the server certificate |
| `tlsCaPem` | PEM string | none | runtime | CA certificates trusted in addition to the system roots |
| `tlsClientCertificatePem` | PEM string | none | runtime | Client certificate chain for mutual TLS |
| `tlsClientPrivateKeyPem` | secret PEM string | none | runtime | Private key of the client certificate |
| `tables` | array of strings | `[]` | state | Tables or views to read. The snapshot requires a nonempty list |
| `tableKeys` | array of `{table, keyColumns}` | `[]` | state | Keys for tables and views without a primary key; identity is never inferred from a column name |
| `labels` | array of strings | `[]` | state | Upper bound on the tables read, within `tables`; empty reads all of `tables`. Each query's labels narrow it further |
| `maxProtocolBytes` | integer | `16777216` | runtime | Largest packet or catalog result accepted, in bytes, at least 256 |
| `ioTimeoutMs` | integer | `30000` | runtime | Deadline for connection setup and for every read |
| `serverId` | integer | derived from the served source's ID | runtime | Replica server ID, `1..=4294967295` |
| `startFrom` | `end`, `beginning`, `gtid`, `position`, `snapshot` | `end` | state | Must stay `end` for a snapshot |

The remaining source settings (`heartbeatIntervalMs`, `startGtidSet`,
`startBinlogFile`, `startBinlogPosition`, `snapshotLockTimeoutMs`,
`maxTransactionChanges`, `maxTransactionBytes`, `maxTransactionDurationMs`,
`reconnectBudgetMs`) are accepted and checked with the source's rules and
defaults.

A snapshot without a nonempty `tables`, or with a `startFrom` other than
`end`, is refused when the graph asks for the provider's description, before
any connection; the refusal names `tables` or `startFrom`. The source's own
rules (`host`, `port`, TLS, `tables`, the `start*` fields) are checked the
same way.

## Example

A standalone snapshot serving a MySQL row-change source:

```yaml
secretStores:
  vault: {kind: drasi.secret-store/file, config: {path: ./secrets.json}}
sources:
  items:
    kind: drasi.source/mysql-changes
    bootstrap: {provider: items-snapshot}
    config: {database: shop, user: drasi, password: "${secret:MYSQL_PASSWORD}", tables: [items]}
bootstrapProviders:
  items-snapshot:
    kind: drasi.bootstrap-provider/mysql-snapshot
    config:
      database: shop
      user: reader
      password: "${secret:MYSQL_PASSWORD}"
      tables: [items]
```

The coordinated provider, named on its source:

```yaml
secretStores:
  vault: {kind: drasi.secret-store/file, config: {path: ./secrets.json}}
stateStores:
  main: {kind: drasi.state-store/rocksdb, config: {path: indexes}}
sources:
  items:
    kind: drasi.source/mysql-transactions
    stateStore: main
    bootstrap: {provider: items-bootstrap}
    config: {database: shop, user: drasi, password: "${secret:MYSQL_PASSWORD}", tables: [items], startFrom: snapshot}
bootstrapProviders:
  items-bootstrap: {kind: drasi.bootstrap-provider/mysql-coordinated}
```

## Capabilities

| Kind | Completion | Pairing protocol | Source progress | Namespace |
|---|---|---|---|---|
| `drasi.bootstrap-provider/mysql-coordinated` | durable | `drasi.protocol.mysql.coordinated-transactions` | the subscriber's | served source |
| `drasi.bootstrap-provider/mysql-snapshot` | durable | none | none | served source |

The graph refuses the coordinated provider on a source that does not declare
its protocol, and an unpaired provider on a source that requires it, when the
provider's edge binds. Every provider reads only the tables whose label (the
table name) the requesting query declares; a catch-up replays whole
transactions, without label filtering.
