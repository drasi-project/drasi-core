# Identifier grammar

Drasi stores and exchanges several kinds of string identifiers: factory kinds,
protocol identifiers, schema IDs and contract IDs. This page is the reference
for their form. Kind identifiers and persisted contract identifiers have
different rules (see [Changing an identifier](#changing-an-identifier)).

## Factory kinds

A factory kind names a graph-component or resource implementation. It is the
`ImplementationIdentity` name in graph definitions, configuration snapshots
and plugin metadata, and the key a host uses to find a factory.

```text
<publisher>.<role>/<name>
```

- `<publisher>` owns the namespace. It and `<name>` are nonempty lowercase
  ASCII words of letters or digits joined by single hyphens; neither allows
  dots, underscores, empty words or leading/trailing hyphens. `drasi` is the
  publisher of every kind this repository ships, including the built-in kinds;
  tests also use other publishers, such as `test.source/feed`.
- `<role>` is exactly one of `source`, `bootstrap-provider`,
  `continuous-model`, `reaction`, `service`, `state-store`, `secret-store`,
  `identity-provider`. It must match the factory's declared role.
- `<name>` identifies the implementation within that publisher and role:
  `postgres-changes`, `postgres-transactions`, `postgres-snapshot`, `http`,
  `query`, `rocksdb`. The role is already explicit; names need no role suffix.
- A paired source and bootstrap provider name what they do:
  `drasi.source/postgres-changes`, `PostgresChangesFactory`,
  `PostgresChangesSource`, `drasi.protocol.postgres.coordinated-changes`,
  `drasi.bootstrap-provider/postgres-coordinated-changes`.
- The implementation version is the separate `ImplementationIdentity` version
  field, never part of the kind.

Examples: `drasi.source/postgres-transactions`,
`drasi.bootstrap-provider/mssql-coordinated`,
`drasi.bootstrap-provider/sqlite-snapshot`, `drasi.source/http`,
`drasi.reaction/capture`, `drasi.state-store/rocksdb`,
`drasi.continuous-model/source-time-merge`, `drasi.continuous-model/query`.

A plugin registers one kind per factory, not per output port; a host never
derives a kind from another. The query plugin has one kind,
`drasi.continuous-model/query`: through
the Host SDK the same factory also accepts declared queries (`QueryConfig`)
and their graph resources, such as their indexes, middleware and bootstrap.

A Rust constant holding a kind is named `<NAME>_KIND`, where `<NAME>` is
the kind's name segment in upper snake case: `POSTGRES_TRANSACTIONS_KIND`,
`HTTP_KIND`, `CAPTURE_KIND`, `TRANSACTIONAL_MIDDLEWARE_KIND`,
`ROCKSDB_KIND`. Where one crate has two kinds of the same name in different
roles, the role is added: `<NAME>_<ROLE>_KIND` (`MOCK_SOURCE_KIND`,
`MOCK_BOOTSTRAP_PROVIDER_KIND`). Constant names are not parsed to
discover kinds or roles. Code uses a kind's constant instead of
repeating the string.

A plugin's factory type is named after the same kind, so the crate, the kind
and the factory type say one name:

- a database factory is `<System><Name>Factory`, because its kinds
  name their output (`drasi.source/mysql-changes` is `MySqlChangesFactory`,
  `drasi.bootstrap-provider/mssql-snapshot` is `MsSqlSnapshotFactory`);
- every other plugin crate `drasi-<role>-<name>` names its factory
  `<Name><Role>Factory` (`drasi-reaction-capture`, `drasi.reaction/capture`,
  `CaptureReactionFactory`), a continuous model crate
  `drasi-continuous-model-<name>` names it `Continuous<Name>Factory` after the
  derived name (`drasi-continuous-model-view`, `drasi.continuous-model/view`,
  `ContinuousViewFactory`), and a second kind in the same crate uses its own
  name (`drasi.reaction/http-delivery` is `HttpDeliveryReactionFactory`).

A host refuses a kind it does not know. Renamed kinds have no aliases.

`drasi_contracts::Kind::parse` checks the grammar; `parse_as` also checks the
role. SDK plugin definition, DrasiLib factory registration and definition
compilation all enforce it. `Role` spans all eight roles; `ComponentRole`
spans the five graph-component roles, `ResourceRole` the three resource roles.
Serialized role values are camelCase (`bootstrapProvider`, `stateStore`);
kinds and package names use the kebab spelling above. A Continuous Query
is a `continuousModel` with the `continuous_query` descriptor flag, not a
separate role or semantic-kind enum.

## Plugin packaging

A plugin is a library, not a kind or a component. A role-specific package
is `drasi-<role>-<name>` with the role spelled exactly as in a kind:
`drasi-bootstrap-provider-postgres`, `drasi-continuous-model-query`,
`drasi-state-store-rocksdb`, `drasi-identity-provider-test-fixture`.
`check_package_role` refuses a kind of a different role in such a package.
It reads the plugin ID passed to `PluginDefinition::new` (or
`new_with_bootstrap`, `new_with_providers`), when the definition is built and
again when the Host loads the library, so that ID must be the Cargo package
name (`env!("CARGO_PKG_NAME")`) for the rule to apply. Nothing else reads a
kind's role from a package name.

A multi-role plugin carries no role in its package name: `drasi-mock` in
`components/mock/` registers `drasi.source/mock` and
`drasi.bootstrap-provider/mock`. One library may also register several
kinds of one role. Two crates in `components/` are not plugins and carry no
role either: `drasi-bridge` is DrasiLib's built-in bridge
(`drasi.source/bridge`, `drasi.reaction/bridge`), which a host links
statically with `drasi_bridge::built_in()` and never builds or loads as a
plugin library, and `drasi-http-delivery-receiver` is a library an
application hosts to receive `drasi.reaction/http-delivery` batches.

`[package.metadata.drasi-plugin]` declares `abi-version` and `name`, the
published plugin name (the package name without `drasi-`), never a factory
kind. A published `metadata.json` records `package` (Cargo package) and
`name` (published name); the OCI annotation is `io.drasi.plugin.name`.
Registry paths use `<registry>/plugin/<name>` and directory tags
`plugin.<name>`. A release tag adds a platform suffix, taken from the target
triple, to the version (`0.1.8-linux-amd64`): `linux-amd64`,
`linux-musl-amd64`, `darwin-arm64`, `windows-amd64` for GNU and
`windows-msvc-amd64` for MSVC builds. The Host SDK's resolver looks only for
the suffix of the platform it runs on. See
[Plugin interface](reference/plugin-interface.md).

Local registry references use the same `plugin/<name>` identity.
`plugin_reference_from_filename` preserves the full package suffix, so
`libdrasi_mock.dylib` maps to `plugin/mock`, not `plugin/source-mock`.
The kinds registered by a library do not determine its repository reference.

## Resource identifiers and purposes

A definition declares `stateStores`, `secretStores` and `identityProviders`;
their resource IDs are `state-store/<name>`, `secret-store/<name>` and
`identity-provider/<name>`. It selects a state store with `stateStore` on
components, admissions, pipes and defaults (`defaults.stateStore.<role section>`).
Built-in kinds include `drasi.state-store/memory` and the program-supplied
`drasi.<role>/application` kinds.

`ResourceRole` describes a declared resource's role. DrasiLib's thirteen-value
`ResourcePurpose` describes how a bound resource is used: `Bootstrap`,
`Middleware`, `Inspection`, `Identity`, `StateStore`, `SecretStore`, `State`,
`Pipe`, `Checkpoint`, `Outbox`, `FutureQueue`, `OutputCatalogue`, `Component`.
`StateStore` is a store; `State` is data kept in a store. Dependency slots
`indexes`, `storage` and `processing` retain their names.

## Protocol identifiers

A protocol identifier names an agreement between components rather than an
implementation: a source/bootstrap coordination protocol
(`BootstrapProtocol::name`) or an element identity scheme
(`ElementIdentity::scheme`). It never has the factory kind's `/` form, so the
two cannot be confused.

```text
drasi.protocol.<family>.<name>
```

- `<family>` names the system (for example `postgres`, `mysql`, `sqlite`),
  not the kind's publisher or role; `<name>` names the protocol. Both use
  lowercase words joined by hyphens. This protocol-specific segment is not
  a plugin classification.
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
(`drasi.graph-change`); the version is the separate `SchemaVersion`. The
record encoding has its own persisted format name
(`drasi-element-msgpack-v2`). Query results use the same graph-change schema
(`QueryChangeCodec::schema`); there is no separate query-row schema.

## Contract IDs

Contract IDs name persisted or wire-level contracts: envelope annotation and
context keys, stable-ID hash domains, codec headers and stored record formats.

New contract IDs use:

```text
drasi.<topic>.v<N>
```

with `<topic>` in lowercase kebab-case, dot-separated when nested
(`drasi.delivery-stream.query.v1`).

IDs written in other forms keep them until their format version changes,
because changing the string changes stored data or stable hashes:

| Form | Examples |
|---|---|
| `.v<N>` (the form for new IDs) | `drasi.query-output.v1`, `drasi.delivery.v1`, `drasi.source-transaction.v1` |
| `/v<N>` | `drasi.internal.change-envelope/v1`, `drasi.computation.schema/v1`, `drasi.computation.context-root/v1`, `drasi-current-state/v1` |
| `-v<N>` | `drasi-element-msgpack-v2`, `drasi-config-v1` |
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
