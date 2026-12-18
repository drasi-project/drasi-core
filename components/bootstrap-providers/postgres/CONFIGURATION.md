# PostgreSQL bootstrap providers: configuration

`drasi-bootstrap-provider-postgres` supplies the starting state of a PostgreSQL
source's subscribers. The two coordinated kinds pair with the
[PostgreSQL source](../../sources/postgres/CONFIGURATION.md) and take no
configuration; the standalone snapshot reads tables once, read-only, with
its own connection settings. What the providers do is in the
[README](README.md); the checklist they meet is the
[bootstrap provider standard](../STANDARD.md).

## Kinds

Every kind is implementation `1`, configuration version `1`.

| Kind | Configuration | Serves |
|---|---|---|
| `drasi.bootstrap-provider/postgres-coordinated` | none (`{}`) | A `drasi.source/postgres-transactions` source: each subscriber's snapshot or catch-up, with a gap-free handover to whole-transaction changes |
| `drasi.bootstrap-provider/postgres-coordinated-changes` | none (`{}`) | A `drasi.source/postgres-changes` source: the same, with a handover to row changes |
| `drasi.bootstrap-provider/postgres-snapshot` | [fields below](#fields) | Any source: a read-only `REPEATABLE READ` snapshot of explicit tables, with no replication slot and no watermark |

The coordinated providers are opened by the source's coordinator from the
source's own identity, stream, publication, tables, keys and slot ownership,
so a `config` on them is refused.

## Fields

`drasi.bootstrap-provider/postgres-snapshot` takes one flat object. Keys are camelCase at every
level and unknown keys are refused. The served source and stream are not
configured: they come from the source whose `bootstrap` names the provider.
The connection, TLS and key settings are the PostgreSQL source's own
(`drasi_postgres_common::capture::definition`).

The **Change** column says what changing the field means: `state` (the
starting state no longer applies), `runtime` (the provider is built again)
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)).

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `host` | string | `localhost` | runtime | Server host name or address |
| `port` | integer | `5432` | runtime | Server port, `1..=65535` |
| `database` | string | required | state | Database to read |
| `user` | string | required | runtime | Login role; `SELECT` on the tables suffices |
| `password` | secret string | none | runtime | Login password, a secret reference |
| `sslMode` | `disable`, `prefer`, `require` | `require`; `prefer` for `localhost` or a loopback address | runtime | `disable`: plaintext. `prefer`: TLS when the server offers it. `require`: TLS, verifying the certificate chain and the host name |
| `tlsCaPem` | PEM string | none | runtime | CA certificates trusted in addition to the system roots, at most 256 KiB |
| `tlsClientCertificatePem` | PEM string | none | runtime | Client certificate chain for mutual TLS; needs `tlsClientPrivateKeyPem` and an `sslMode` other than `disable` |
| `tlsClientPrivateKeyPem` | secret PEM string | none | runtime | Private key (PKCS#8, PKCS#1 or SEC1) of the client certificate |
| `tables` | array of strings | required | state | Tables to read, as `schema.table` (`public` may be omitted); at least one, at most `maxTables`, no duplicates |
| `tableKeys` | array of `{table, keyColumns}` | `[]` | state | Keys for tables without a usable primary key; each `table` must be in `tables` |
| `maxTables` | integer | `256` | runtime | Most tables in `tables`, at least 1 |
| `maxProtocolBytes` | integer | `16777216` | runtime | Largest protocol message or catalog result accepted, in bytes, at least 64 |
| `ioTimeoutMs` | integer | `30000` | runtime | Deadline for connecting and for each catalog or row read |
| `maxDurationMs` | integer | `300000` | runtime | Deadline for the whole snapshot |

Rows of tables without a usable key get snapshot-local UUID identities, with
a warning. Missing tables, decoding errors and expired deadlines fail the
snapshot rather than end it early.

## Example

A standalone snapshot serving an HTTP source:

```yaml
secretStores:
  vault: {kind: drasi.secret-store/file, config: {path: ./secrets.json}}
sources:
  orders:
    kind: drasi.source/http
    bootstrap: {provider: orders-snapshot}
    config: {port: 9000}
bootstrapProviders:
  orders-snapshot:
    kind: drasi.bootstrap-provider/postgres-snapshot
    config:
      host: db.example.com
      database: shop
      user: reader
      password: "${secret:PG_PASSWORD}"
      tables: [public.orders]
```

A coordinated provider paired with its source, which keeps its progress on a
durable store:

```yaml
secretStores:
  vault: {kind: drasi.secret-store/file, config: {path: ./secrets.json}}
stateStores:
  main: {kind: drasi.state-store/rocksdb, config: {path: indexes}}
sources:
  orders:
    kind: drasi.source/postgres-transactions
    stateStore: main
    bootstrap: {provider: orders-bootstrap}
    config:
      database: shop
      user: drasi
      password: "${secret:PG_PASSWORD}"
      publication: orders_pub
      coordinatedSnapshot: true
bootstrapProviders:
  orders-bootstrap: {kind: drasi.bootstrap-provider/postgres-coordinated}
```

## Capabilities

| Kind | Completion | Pairing protocol | Source progress | Namespace |
|---|---|---|---|---|
| `drasi.bootstrap-provider/postgres-coordinated` | durable | `drasi.protocol.postgres.coordinated-transactions` | the subscriber's | served source |
| `drasi.bootstrap-provider/postgres-coordinated-changes` | durable | `drasi.protocol.postgres.coordinated-changes` | the subscriber's | served source |
| `drasi.bootstrap-provider/postgres-snapshot` | quiescent | none | none; an independent read-only point in time | served source |

The graph refuses a paired provider on a source that does not declare the
same protocol, when the provider's edge binds. Every provider reads only the
tables whose label the requesting query declares.
