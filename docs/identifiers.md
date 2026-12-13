# Identifier grammar

Drasi stores and exchanges several kinds of string identifiers: factory kinds,
protocol identifiers, schema IDs and contract IDs. This page is the reference
for their form. New identifiers follow it; existing stored identifiers change
only together with a format version (see [Changing an identifier](#changing-an-identifier)).

## Factory kinds

A factory kind names a component or provider implementation. It is the
`ImplementationIdentity` name in graph definitions, configuration snapshots,
plugin metadata and lockfiles, and the key a host uses to find a factory.

```text
drasi.<family>/<name>
```

- `<family>` is one lowercase word naming the system the implementation
  belongs to:
  - a database: `postgres`, `mysql`, `mssql`, `sqlite`, `garnet`, `rocksdb`;
  - `network` for network transports (HTTP, gRPC, SSE, OpenTelemetry);
  - `standard` for the built-in plugins without an external system;
  - `bridge` for the cross-instance bridge;
  - `file` for file-backed services;
  - `query` for the query plugin;
  - a host service: `lib` for components built into DrasiLib, `host` for
    components built into the Host SDK and its instance host;
  - `test` for fixtures in tests only.
- `<name>` is lowercase kebab-case. It names what the implementation produces
  or does (`changes`, `transactions`, `snapshot`, `coordinated-bootstrap`,
  `storedproc`, `indexes`, `counter`).
- A role suffix (`-source`, `-reaction`, `-bootstrap`, ...) is used in two
  cases only. In the `network` family every kind names its transport and its
  role (`http-source`, `http-reaction`, `otel-source`, `sse-reaction`), because
  the family has several transports and one transport can serve several
  roles. In any other family, a suffix tells apart kinds that would otherwise
  share a name in different roles (`drasi.standard/mock` and
  `drasi.standard/mock-bootstrap`). A kind whose name is a role
  (`drasi.bridge/source`, `drasi.file/secret-store`) takes no further suffix.
- One plugin output has one name: the kind, its factory, the component type,
  its modules, its protocol identifiers and its paired bootstrap kind say the
  same word (`drasi.postgres/changes`, `PostgresChangesFactory`,
  `PostgresChangesSource`, `drasi.protocol.postgres.coordinated-changes`,
  `drasi.postgres/coordinated-changes-bootstrap`).
- The implementation version is the separate `ImplementationIdentity` version
  field, never part of the kind.

Examples: `drasi.postgres/transactions`, `drasi.mssql/coordinated-bootstrap`,
`drasi.sqlite/snapshot`, `drasi.network/http-source`,
`drasi.standard/capture`, `drasi.rocksdb/indexes`, `drasi.lib/source-time-merge`,
`drasi.query/indexed`.

A plugin has one kind per output it produces; a host never derives a kind
from another. The query plugin has one kind, `drasi.query/indexed`: through
the Host SDK the same factory accepts declared queries (`QueryConfig`) and
their graph resources, including the result catalog.

A Rust constant holding a kind is named after the kind: the family and name
in upper snake case (`drasi.postgres/transactions` is `POSTGRES_TRANSACTIONS`,
`drasi.network/http-source` is `NETWORK_HTTP_SOURCE`,
`drasi.standard/capture` is `STANDARD_CAPTURE`, `drasi.lib/middleware`
is `LIB_MIDDLEWARE`). Every built-in kind has one such constant,
and code uses it instead of repeating the string.

A plugin's factory type is named after the same kind, so the crate, the kind
and the factory type say one name:

- a database family's factory is `<System><Name>Factory`, because its kinds
  name their output (`drasi.mysql/changes` is `MySqlChangesFactory`,
  `drasi.mssql/snapshot` is `MsSqlSnapshotFactory`);
- every other plugin crate `drasi-<role>-<name>` names its factory
  `<Name><Role>Factory` (`drasi-reaction-capture`, `drasi.standard/capture`,
  `CaptureReactionFactory`), a continuous model crate
  `drasi-continuous-<name>` names it `Continuous<Name>Factory` after the
  derived name (`drasi-continuous-view`, `drasi.standard/view`,
  `ContinuousViewFactory`), and a second kind in the same crate uses its own
  name (`drasi.network/http-delivery` is `HttpDeliveryReactionFactory`).

A host refuses a kind it does not know. Renamed kinds have no aliases.

## Protocol identifiers

A protocol identifier names an agreement between components rather than an
implementation: a source/bootstrap coordination protocol
(`BootstrapProtocol::name`) or an element identity scheme
(`ElementIdentity::scheme`). It never has the factory kind's `/` form, so the
two cannot be confused.

```text
drasi.protocol.<family>.<name>
```

- `<family>` and `<name>` follow the factory-kind rules.
- When the carrying type has its own version field (`BootstrapProtocol::version`),
  the version stays there. Otherwise the version is a `.v<N>` suffix
  (`drasi.protocol.sqlite.elements.v1`).

Examples: `drasi.protocol.postgres.coordinated-transactions`,
`drasi.protocol.mysql.coordinated-transactions`,
`drasi.protocol.sqlite.coordinated-snapshot`.

A Rust constant holding a protocol identifier is named `PROTOCOL_` followed
by the family and name in upper snake case, without a version suffix
(`drasi.protocol.postgres.coordinated-changes` is
`PROTOCOL_POSTGRES_COORDINATED_CHANGES`, `drasi.protocol.sqlite.elements.v1`
is `PROTOCOL_SQLITE_ELEMENTS`).

## Schema IDs

A `SchemaId` names the shape of records in an envelope. It is version-free
(`drasi.graph-change`, `drasi.query-row`); the version is the separate
`SchemaVersion`. The record encoding has its own persisted format name
(`drasi-element-msgpack-v2`, `drasi-query-row-bincode1`).

## Contract IDs

Contract IDs name persisted or wire-level contracts: envelope annotation and
context keys, stable-ID hash domains, codec headers and stored record formats.

New contract IDs use:

```text
drasi.<topic>.v<N>
```

with `<topic>` in lowercase kebab-case, dot-separated when nested
(`drasi.delivery-stream.query.v1`).

Existing IDs written in other forms keep them until their format version
changes, because changing the string changes stored data or stable hashes:

| Form | Examples |
|---|---|
| `.v<N>` (current form) | `drasi.query-output.v1`, `drasi.delivery.v1`, `drasi.source-transaction.v1` |
| `/v<N>` | `drasi.internal.change-envelope/v1`, `drasi.computation.schema/v1`, `drasi.computation.context-root/v1`, `drasi-current-state/v1` |
| `-v<N>` or a bare number | `drasi-element-msgpack-v2`, `drasi-query-row-bincode1`, `drasi-config-v1` |
| `computation:<topic>:v<N>` metadata and checkpoint keys (internal keys start with a NUL byte) | `computation:delivery:v1`, `computation:middleware-output:v1`, `\0computation:pending-output:v1`, `\0computation:processing-input:v1:`, `\0computation:scheduled-work:v1`, `\0computation:query-bootstrap-state:v1` |
| other stored keys and scopes | `computation-reset-v1` (a query's reset marker), `computation-processing-reset-v1` (a stateful continuous model's reset marker), `computation-pipe-subscriber`, `computation:input-owner:` (a prefix), the index storage scope `computation` |

These are format versions, not code namespaces: the "computation" and "v1"
in them are part of the stored format and stay when code names change.

## Changing an identifier

- A factory kind or protocol identifier is stored in graph definitions,
  configuration snapshots and bootstrap state. Renaming one is a breaking
  change: a stored graph naming the old kind no longer loads, and no alias is
  kept.
- A schema ID or contract ID that reaches storage or a stable hash changes
  only together with its format version: the new version gets the new form
  and the reader decides whether the old version is still accepted.
