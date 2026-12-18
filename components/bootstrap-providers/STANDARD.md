# Bootstrap provider standard

This standard says how to write a bootstrap provider: a `BootstrapFactory`
and the providers it creates. It applies to every crate in this directory
and to the paired provider that a source library's coordinator opens. It
states what a provider must do beyond compiling against the plugin SDK;
read it with the [plugin SDK guide](../plugin-sdk/README.md) and the
developer guide's
[bootstrap provider chapter](../../lib/docs/developer-guide/README.md#23-write-a-bootstrap-provider-plugin).
The checklist at the end lists every rule.

The reference implementations, by form:

| Form | Reference | Where to look |
|---|---|---|
| Standalone, quiescent, with an owned reader | `drasi.bootstrap-provider/http` | `http/src/lib.rs` (`HttpBootstrapProviderFactory`), `http/src/snapshot.rs` (`HttpBootstrapProvider`) |
| Standalone, quiescent, with a declared element identity | `drasi.bootstrap-provider/sqlite-snapshot` | `sqlite/src/lib.rs` (`SqliteSnapshotFactory`), `sqlite/src/snapshot.rs` |
| Standalone, durable | `drasi.bootstrap-provider/mysql-snapshot` | `mysql/src/lib.rs` (`MySqlSnapshotFactory`), `mysql/src/snapshot.rs` (`MySqlSnapshot`) |
| Paired with its source | `drasi.bootstrap-provider/sqlite-coordinated` with `drasi.source/sqlite-replay-transactions` | `sqlite/src/coordinated.rs`, `../sources/sqlite/src/coordinator.rs`, `../sqlite-common/src/capture/snapshot.rs` (`SqliteSnapshot`) |
| Paired, with a handover intent and catch-up | `drasi.bootstrap-provider/postgres-coordinated` | `postgres/src/lib.rs`, `../sources/postgres/src/bootstrap/snapshot.rs` (`PostgresCoordinatedBootstrap`), `../sources/postgres/src/bootstrap/catch_up.rs` |

## What a bootstrap provider is

A bootstrap provider gives a subscriber the starting state it applies live
changes to. It is a graph component of the role bootstrap provider: a
definition declares it under `bootstrapProviders`, its kind is
`<publisher>.bootstrap-provider/<name>` (`drasi.bootstrap-provider/postgres-snapshot`),
and the SDK refuses a kind with another role segment.

The Host registers each factory as a `BootstrapProvider` node with one
bootstrap output, `snapshot`, and no data ports. The node is connected to a
source's `bootstrap` input, and the source relays its subscribers' sessions
to it, or directly to one continuous model's `bootstrap` input (a
query-local provider). The Host owns the node's lifecycle. The plugin
provides only the factory's metadata, its pure `describe` and, for each
**session** (one subscriber's request for a starting state), a new provider
object that serves that session and nothing else.

A provider takes one of three forms:

| Form | Trait the provider implements | Factory | Use it when |
|---|---|---|---|
| Standalone quiescent | `QuiescentBootstrapProvider` | the crate's own `BootstrapFactory` | The provider streams records only. Its snapshot is exact only while writers are quiet: it reports no position where live changes take over. `http`, `postgres-snapshot`, `mssql-snapshot`, `sqlite-snapshot` |
| Standalone durable | `DurableBootstrapProvider` | the crate's own `BootstrapFactory` | The provider must answer preparation with something other than `Ready`, or keep handover state, without the source's positions. `mysql-snapshot` asks a volatile subscriber that already completed to refresh (`RefreshVolatile`) |
| Paired | `DurableBootstrapProvider`, opened by the source's coordinator | `PairedBootstrapFactory` | The handover must be exact: the snapshot ends at a position in the source's own history, from which the source's live changes resume, and a returning subscriber can be caught up. Every `*-coordinated` kind |

Choose quiescent unless the provider needs one of the durable hooks. Choose
paired when the handover position belongs to the source; only the source
knows it.

## Types, traits and functions

Import every item from `drasi_plugin_sdk` (contracts through
`drasi_plugin_sdk::contracts`, values through `drasi_plugin_sdk::types`) by
its one path. A provider crate depends on the SDK and on its system's
shared `*-common` crate, never on a graph, query or storage crate.

### The factory and its declaration

| Item | Path | Purpose |
|---|---|---|
| `BootstrapFactory` | `drasi_plugin_sdk` | The trait of an unpaired factory. Required: `metadata`, `describe`, `create`. It has no paired constructor; a definition refuses one whose metadata declares a pairing |
| `BootstrapFactoryEntry` | `drasi_plugin_sdk` | One bootstrap factory of a definition: `Unpaired(Arc<dyn BootstrapFactory>)` or `Paired(Arc<PairedBootstrapFactory>)`. `PluginDefinition::new_with_bootstrap` and `with_bootstrap_factories` take `Vec<impl Into<BootstrapFactoryEntry>>` (`Arc::new(factory).into()`, `paired.into()`) |
| `BootstrapFactoryMetadata` | `drasi_plugin_sdk` | Identity, configuration schema and factory-level declarations. `new(kind, &schema)` gives version `1` of the kind and of its configuration, unpaired, without source progress or independent state. Public fields: `source_progress`, `independent_state`, `pairing`, `fingerprint_version`. `validate_description` checks a description against it |
| `BootstrapOutputDescription` | `drasi_plugin_sdk` (from contracts) | What `describe` returns: `completion`, `pairing`, `namespace`, `identity` |
| `BootstrapCompletionKind` | `drasi_plugin_sdk` | `Quiescent` or `Durable` for a provider; the other variants belong to the Host's ports |
| `ElementNamespace` | `drasi_plugin_sdk` | `ServedSource` or `Own`; `Undeclared` is refused |
| `ElementIdentity` | `drasi_plugin_sdk` | `{ scheme, binding }`: how element IDs are formed, when they must equal the served source's (`drasi_sqlite_common::capture::element_identity`) |
| `BootstrapProtocol` | `drasi_plugin_sdk` | A versioned coordination protocol. The system's `*-common` crate names it (`drasi_postgres_common::capture::coordination::protocol`, `drasi_sqlite_common::capture::coordination_protocol`) |
| `PairedBootstrapFactory` | `drasi_plugin_sdk` | The whole factory of a paired kind: `PairedBootstrapFactory::new(kind, protocol)`. It takes no configuration, declares a durable completion in the served source's namespace and opens its provider from the source's coordinator (`create_with_source_bootstrap`); it has no unpaired constructor |
| `config::{Schema, Field, ValueType}` | `drasi_plugin_sdk` | The configuration schema. `Field::change` marks a field's change class and `Field::secret` a secret |
| `ConfigurationRefusal`, `RefusesSetting` | `drasi_plugin_sdk::contracts` | A refusal that names the setting it refuses (`ConfigurationRefusal::ensure`, `at`; `result.at_setting(field)`, `result.within(field)`) |
| `PluginDefinition::new_with_bootstrap` | `drasi_plugin_sdk` | Publishes the bootstrap factories of a library with no component factories |
| `export_plugin!` | `drasi_plugin_sdk` | Exports the definition from the dynamic library, under the `dynamic-plugin` feature only |

### Sessions and subscribers

| Item | Path | Purpose |
|---|---|---|
| `wire::CreateRequest` | `drasi_plugin_sdk` | The creation request: the configuration, and the scope and ID of the subscriber the session is for |
| `BootstrapSession` | `drasi_plugin_sdk` | What the graph relation supplies: `served` and `labels`. `served()` fails when no served source was supplied; `selects(label)` says whether the subscriber reads a label |
| `ServedSource` | `drasi_plugin_sdk` | `{ source, stream }`: the source whose namespace the records use, and its output stream |
| `BootstrapLabels` | `drasi_plugin_sdk` | The node and relation labels the subscriber reads: `requests_node`, `requests_relation`, `requests` |
| `labels_select` | `drasi_plugin_sdk::contracts` | Whether optional labels (`None` is unrestricted) select a label |
| `SubscriberScope` | `drasi_plugin_sdk` | The subscriber a provider serves. `of_request` refuses a request without a valid scope; the SDK and the Host bind every provider to its subscriber, so a provider keeps no scope of its own |
| `HostSourceProgress` | `drasi_plugin_sdk` | The subscriber's source progress, given to `create` only when the metadata declares `source_progress` |

### Providers and snapshots

| Item | Path | Purpose |
|---|---|---|
| `PluginBootstrapProvider` | `drasi_plugin_sdk` | What `create` returns: `Quiescent(Arc<dyn QuiescentBootstrapProvider>)` or `Durable(Arc<dyn DurableBootstrapProvider>)` |
| `QuiescentBootstrapProvider` | `drasi_plugin_sdk` | All required: `snapshot`, `stop` |
| `DurableBootstrapProvider` | `drasi_plugin_sdk` | All required: `recovery_reader`, `prepare`, `has_pending_snapshot`, `snapshot`, `complete_snapshot`, `completion_state`, `stop` |
| `BootstrapSnapshot` | `drasi_plugin_sdk::contracts` | `{ changes, watermarks }`: the record stream and the watermarks known when it opens |
| `GraphChangeCodec::encode_change` | `drasi_plugin_sdk::contracts` | Encodes one `SourceChange` as an envelope on the served stream |
| `BootstrapPreparation` | `drasi_plugin_sdk::contracts` | `Ready`, `RefreshVolatile` or `ResetRequired` |
| `BootstrapState` | `drasi_plugin_sdk::contracts` | The subscriber-owned handover state: `durability`, `read`, `write` (1 to 65,536 bytes) |
| `BootstrapWatermark` | `drasi_plugin_sdk::contracts` | A position the snapshot reached: a source-driver watermark (`source_id`, `position`) or an output cursor (`producer`), never both |
| `SourceProgressView` | `drasi_plugin_sdk::contracts` | The subscriber's progress reader that a durable provider was bound to |

### Owned work

| Item | Path | Purpose |
|---|---|---|
| `SnapshotWorker`, `SnapshotRun` | `drasi_plugin_sdk::contracts::runtime::workers` | One owned reader per provider: `spawn` or `spawn_blocking` (refused while a previous worker is owned), `cancel`, `join` (the run's result, for the stream; graceful, retains the worker after its timeout), `stop` and `stop_within` (for the provider's `stop`: cancel and join, returning only a failure of stopping), `is_owned`, `is_current`, `cleanup_retries`. The `SnapshotRun` it returns is the run's cancellation |

### Pairing, on the source side

| Item | Path | Purpose |
|---|---|---|
| `HostServices::bootstrap_coordination` | `drasi_plugin_sdk` | The source factory's declaration that it coordinates paired providers. It requires `source_progress` |
| `Factory::bootstrap_coordination` | `drasi_plugin_sdk` | Returns the `SourceBootstrapCoordination`, present exactly when declared |
| `SourceBootstrapCoordination` | `drasi_plugin_sdk` | `create_bootstrap_coordinator(request, progress)`: builds the coordinator, without I/O |
| `PluginSourceBootstrapCoordinator` | `drasi_plugin_sdk` | Required: `protocol`, `create_source`, `open`, `stop`. Optional: `catches_up` (default `false`) and `open_catch_up` (default `CatchUpFailure::Unsupported`) |
| `SourceBootstrapProgress`, `SourceBootstrapLiveProgress` | `drasi_plugin_sdk` | The source's port view for the coordinator, and the live view for the source it creates. `create_source` also receives the source's other bound services (`ServiceBindings`), such as its on-demand credentials |
| `ensure_coordinated_request` | `drasi_plugin_sdk` | Refuses a source creation request that is not the coordinator's own |
| `LiveStartProvider` | `drasi_plugin_sdk` | The paired provider for a new subscriber of a source that takes no snapshot: it completes at once with nothing |
| `BootstrapCoordination` | `drasi_plugin_sdk::contracts` | The source's offer in its description: `{ protocol, required, catch_up }` |
| `SourceCatchUp`, `CatchUpFailure` | `drasi_plugin_sdk::contracts` | A returning subscriber's saved position, and the two typed catch-up failures |
| `SourceBootstrapMetadata`, `SourceBootstrapPairing` | `drasi_plugin_sdk` | What a paired factory receives in place of the source's configuration: the source, protocol, query, labels and catch-up request |

### Test kits and helpers

| Item | Path | Purpose |
|---|---|---|
| `testing::BootstrapConformance`, `testing::PairedBootstrapConformance`, `testing::SnapshotExpectation`, `testing::TestBootstrapState` | `drasi_plugin_sdk` (feature `test-support`) | The standalone and paired kits ([Tests](#tests)) |
| `testing::TestHost` | `drasi_plugin_sdk` (feature `test-support`) | The Host service doubles; `BootstrapConformance::with_host` takes one to bind the subscriber's progress |
| `testing::assert_bootstrap_changes` | `drasi_plugin_sdk` (feature `test-support`) | Checks each setting's change class from a table of JSON pointers |
| `testing::bootstrap_fingerprints` | `drasi_plugin_sdk` (feature `test-support`) | The fingerprints the Host computes, with secret placeholders |
| `config::ensure_camel_case` | `drasi_plugin_sdk` | Checks every published key, at every level |
| `__host::ExportedPlugin::new` | `drasi_plugin_sdk` | Builds the exported library from `plugin()`, as a host loads it |

## Lifecycle

The Host owns the node: its Initialize, Start, Pause, Resume, Stop and
Dispose hooks run no plugin code. A bootstrap provider has no management, so
there is no update assessment or apply, and it owns no graph state, so there
is no reset or erase. What the plugin implements runs at these points, in
order:

| Step | When | What the provider does | What it never does |
|---|---|---|---|
| Definition | The library loads (`plugin()`) | `PluginDefinition::new_with_bootstrap` validates each factory's metadata: its kind and role, the package's role, a nonzero configuration version, the schema's structure, a pairing only with `source_progress`, and `independent_state` only without progress or pairing | Read the environment or the clock |
| Describe | At apply, preview, partial edits and seeding for each provider a change adds or updates, and again at every build | `describe` parses the whole configuration and returns its `BootstrapOutputDescription`. The Host checks the schema first and `validate_description` after. Secrets arrive as placeholders. The Host computes the fingerprints from the schema's change marks | I/O, clock reads, secret resolution, or a result that depends on anything but the configuration |
| Bind | The graph binds the provider's edge, and when a definition is applied | Nothing: the graph checks the edge with the description (see [What the graph checks](#what-the-graph-checks)) | Infer compatibility from configuration keys or a first session |
| Create | A subscriber requests a session | Unpaired: `create(request, session, progress)` builds a provider for that subscriber from configuration only. Paired: the source's coordinator opens the provider (`open` or `open_catch_up`) and the SDK hands it over through `create_with_source_bootstrap` | I/O, worker spawns, token fetches, secret resolution beyond validation |
| Scope check | Before the Host uses the provider | Nothing: the SDK and the Host refuse any subscriber other than the one the session is for | Keep a scope check of its own |
| Prepare | Before the subscriber decides whether its saved state can be reused | Durable: `prepare(state)` answers `Ready`, `RefreshVolatile` or `ResetRequired`, then `has_pending_snapshot`. Quiescent: the SDK answers `Ready` and not pending | Start the external read |
| Snapshot | Once per preparation | `snapshot` opens the record stream. A durable provider writes its handover intent to `state` before it initializes anything external | Return watermarks from a quiescent provider (refused) |
| Records | The Host polls the stream, one envelope per call | The stream yields the records in order, or an error | Truncate, or end a failed read as a successful one |
| Complete | After the stream ends | Durable: `complete_snapshot` returns the watermarks known only now, and `completion_state` the final handover state, which the subscriber commits atomically with them and its completed marker | Commit anything itself |
| Cancel | The stream is dropped | The provider's owned work is asked to stop | Let a dropped stream stop a later run |
| Stop | Always, before the Host reuses the provider, stops the subscriber or deprovisions it | `stop` finishes every owned cleanup and returns success only when nothing it owns runs | Succeed with work still running |
| Release | The Host drops the provider | Nothing more | |

A preparation that answered other than `Ready` may be repeated before the
snapshot. After `stop`, the same provider can be prepared again. A failed or
cancelled operation leaves the provider unusable until `stop` succeeds.

A paired provider's coordinator has its own lifecycle, on the source side.
`create_bootstrap_coordinator` builds it without I/O when a source that
declares coordination has a provider connected to its `bootstrap` input.
`create_source` builds the source through it. `open` and `open_catch_up`
open one provider per session. `stop` retires the coordinator's workers and
leases before the Host revokes its progress readers
(`../sources/sqlite/src/coordinator.rs`, `Coordinator`).

A configuration change of the provider node is planned from its
fingerprints, as for any component
([change plans](../../docs/reference/capabilities.md#fingerprints-and-change-marks)).
A state change recreates the node without its data, so its subscribers that
keep state are rebuilt with it. A runtime change only builds the node again.
A `live` change does the same, because the node has no live update.

## Declaration

### Metadata

- Build the metadata with `BootstrapFactoryMetadata::new(kind, &definition())`
  and change only the fields the provider needs, with struct update syntax
  (`postgres/src/lib.rs`, `PostgresSnapshotFactory::metadata`).
- Declare `independent_state` when opening a provider is a read-only point
  in time that initializes neither the source nor the subscriber. The SDK
  requires a quiescent, unpaired provider without source progress for it,
  and the Host then also offers the provider's output as an independent
  read. `postgres-snapshot`, `mssql-snapshot` and `sqlite-snapshot` declare
  it (`mssql/src/lib.rs`, `snapshot_metadata`).
- Declare `source_progress` only for a provider that binds the subscriber's
  source progress. A paired factory declares it (`PairedBootstrapFactory`
  does); no unpaired provider in this directory does.
- Leave `fingerprint_version` at `1`. Raise it only when the meaning of the
  fingerprints changes: a new version is a state change of every provider of
  the kind.

### `describe`

`describe` returns the facts the graph checks:

| Fact | Values | Meaning |
|---|---|---|
| `completion` | `Quiescent`, `Durable` | Quiescent: records only, always ready, no watermarks, no completion state, no progress binding. Durable: anything else |
| `pairing` | a protocol, or `None` | The coordination protocol the provider requires of the source it serves. It equals the metadata's `pairing` |
| `namespace` | `ServedSource`, `Own` | `ServedSource`: the records use the element namespace and output stream of the served source. `Own`: they carry their own identities |
| `identity` | an `ElementIdentity`, or `None` | The element identities the provider produces, when they must equal the served source's |

- `describe` is pure. It parses the whole typed configuration, with the same
  function `create` uses, so every rule that needs no I/O refuses the
  definition before anything runs. Keep one parse function for both
  (`sqlite/src/lib.rs`, `parse`; `http/src/config.rs`,
  `HttpBootstrapConfig::from_value`).
- A rule about one setting refuses with a `ConfigurationRefusal` naming it:
  `ConfigurationRefusal::ensure(condition, "maxPages", message)`, or
  `result.at_setting("tlsCaPem")` and `result.within("settings")` for a
  checker that does not name the setting itself
  (`../network-common/src/client_tls.rs`, `ClientTls::validate`). The Host
  turns any other error into a refusal of the whole configuration.
- A rule that reads a secret's value names that secret's setting. At
  declaration a secret is a placeholder; DrasiLib asks again with the
  resolved value only when the refusal names the placeholder's setting.
- A paired or progress-bound provider declares `Durable`. A paired provider
  declares `ServedSource`. The SDK checks both, the pairing, a declared
  namespace, and a quiescent completion for `independent_state`
  (`BootstrapFactoryMetadata::validate_description`).
- Declare `identity` when the provider forms element IDs from settings the
  served source must share, so that a mismatch is refused when the edge
  binds rather than producing duplicate elements. `sqlite-snapshot` declares
  the identity of its `tables` and `tableKeys`
  (`sqlite/src/lib.rs`, `SqliteSnapshotFactory::describe`).
- A provider claims no capability. Its pairing, namespace and identity are
  relational facts, checked on its edge. Plugins never declare bootstrap
  port facts: the Host owns every bootstrap port.

### Fingerprints

The Host computes a provider's fingerprints from the change marks of its
published schema (`Field::change`, published as `x-drasi-change`) and
`fingerprint_version`.

- Mark `state` (the default for an unmarked field) what decides the starting
  state subscribers get: the file, database, tables, keys, endpoints,
  requests and mapping, and the label bounds.
- Mark `runtime` what only builds the provider again: hosts, ports,
  credentials, TLS, deadlines, bounds, buffering and transport settings.
- Mark each field at its declaration. A nested member without its own mark
  takes its parent's. Never derive marks from a list of field names
  (`sqlite/src/config.rs`, `definition`).
- A shared option keeps the mark its `*-common` crate gives it where the
  option is declared. The connection options of
  `drasi_network_common::client_tls` (`ClientTls::fields`, `TlsMode::option`,
  `ServerVerification::option`) are `runtime`; do not mark them again.
- A secret never enters a fingerprint; the SDK replaces its value with one
  marker.

### What the graph checks

The graph checks each bootstrap edge with `check_bootstrap_edge`
(`drasi_plugin_sdk::contracts`) when a definition is applied and when the
edge binds:

1. A paired provider requires a source relay whose offered protocol is the
   provider's. A source whose offer is `required` refuses an unpaired
   provider.
2. A provider in the `ServedSource` namespace requires a served source: the
   source whose `bootstrap` input it is connected to, or the single source a
   query-local provider's subscriber reads.
3. A declared `identity` must equal the served source's declared element
   identity.
4. The receiving input must accept the completion. A quiescent input accepts
   only a quiescent provider, a bounded input a quiescent provider or an
   output cut, a durable input any. Behind a source relay, the relay
   completes as the provider on the source's own `bootstrap` input does.

A mismatch in a definition refuses it at the subscriber's
`bootstrap.provider`. At bind, the graph change is kept, the edge is failed
and unbound, and the subscriber carries a terminal binding failure until
either side changes. An undeclared fact satisfies no requirement.

## Configuration

- One flat object with lowerCamelCase keys, every field described: the
  plugin definition refuses any other key and an undescribed field, and
  publishes the descriptions to hosts (`BootstrapFactoryMetadata::details`). Structure that a flat object
  cannot express, such as a list of endpoints with settings of their own,
  goes under one typed nested object (`http`: `settings.endpoints`).
- `#[serde(rename_all = "camelCase", deny_unknown_fields)]` on every type
  the configuration is deserialized into, nested ones included. No
  snake_case aliases. A provider that adds its own fields to a shared
  settings type takes them out of the object before it parses the rest
  (`mysql/src/config.rs`, `MySqlBootstrapConfig::from_value`), because
  `deny_unknown_fields` does not work through `#[serde(flatten)]`.
- Never configure what the graph relation supplies (the served source, its
  stream, the subscriber's labels) or what a paired source owns (its
  connection, tables, keys, slot or barrier names, retention). A paired kind
  takes no configuration.
- Publish the schema with one `definition()` function in `config.rs`. Every
  field has a description, and every published default equals the parser's
  default (a computed default uses `Field::default_description`).
- A provider that takes its source's connection settings publishes the
  options its system's `*-common` crate defines for it, and parses them with
  that crate's types. Never copy the source's option list, select options by
  a list of field names, or match names to types. The shared crate decides
  which options a bootstrap provider takes: PostgreSQL, MySQL and SQL Server
  publish `snapshot_options()` (`../postgres-common/src/capture/definition.rs`,
  `../mysql-common/src/capture/definition.rs`,
  `../mssql-common/src/capture/definition.rs`): the connection, credentials,
  TLS, tables, table keys and protocol limits, never source-only settings
  such as `startFrom` or `pollIntervalMs`.
- Refuse a key the published schema does not declare at that key, before
  the schema check, so a source-only setting is refused where it is written
  (`mysql/src/config.rs`, `MySqlBootstrapConfig::from_value`;
  `mssql/src/config.rs`, `MsSqlBootstrapConfig::from_value`).
- A label bound (`nodeLabels`, `labels`, `tables`) is an upper bound on what
  the provider reads. Where an empty bound is allowed, it reads everything
  configured.
- Mark each secret field itself (`password`, an endpoint's `auth.token`),
  never a nested object. Hold secrets in `SecretString`, so `Debug` never
  prints them.

## Sessions

### Served source

A provider in the `ServedSource` namespace takes its namespace from the
graph, never from configuration:

- Take the source and stream from `session.served()?`, which fails when the
  graph supplied none. Emit every record on `served.stream` and form element
  IDs in `served.source`'s namespace.
- Form element IDs and convert values with the code the source uses, from
  the system's `*-common` crate (`drasi_sqlite_common::read_table`,
  `drasi_postgres_common::capture::row_element`). A divergence silently
  corrupts the subscriber's state.

### Labels

Each subscriber sends the node and relation labels it reads
(`BootstrapSession::labels`; a paired provider receives them in `open`). A
subscriber that cannot bound its labels, because middleware may rename them
or it matches unlabelled elements, sends none, which means unrestricted.

- Select before reading: read a table, endpoint or collection only if a
  requested label can come from it (`sqlite/src/snapshot.rs`, `read_inner`;
  `postgres/src/snapshot.rs`, `PostgresSnapshot::begin`).
- Where labels are known only after mapping, read the item and drop the
  elements whose labels are not requested. Match node labels against
  `requests_node` and relation labels against `requests_relation`
  (`http/src/snapshot.rs`, `requested`).
- A requested label outside the configured bound yields nothing. An empty
  request is a real restriction (nothing of that kind); no request selects
  everything configured.

### Subscriber scope

- A provider serves the subscriber it was created for. The SDK and the Host
  check that, once: the Host binds the provider to the subscriber of its
  session, and the SDK checks a paired provider against the subscriber whose
  progress it is bound to. A provider keeps no scope and implements no check.
- An unpaired factory that requires a scope refuses a request without one in
  `create` (`SubscriberScope::of_request`).

## Snapshots

- Encode each record with `GraphChangeCodec::encode_change` on the served
  stream. Number the records from 1 in the order they are emitted, as every
  provider here does.
- Stream the records through a bounded channel, so a slow subscriber applies
  backpressure; never collect the whole snapshot first. Bound response,
  row and metadata sizes, and fail on a record that exceeds them rather than
  truncating it (`sqlite/src/snapshot.rs`, `SnapshotWork::read_inner`).
- Give the whole snapshot a deadline of its own, and each external call one.
- A failure fails the session: the stream yields the error. Never end a
  failed, cancelled or partial read as a complete one: report completion
  only after the reader finished (`http/src/snapshot.rs`, the stream's final
  `join`).
- A quiescent provider returns no watermarks; the SDK refuses them.

## Durable providers

- `prepare(state)` checks the subscriber's progress and saved handover state
  and answers:
  - `Ready` to serve;
  - `RefreshVolatile` when a volatile subscriber must discard what it has and
    prepare again (`mysql/src/snapshot.rs`, `MySqlSnapshot::prepare`);
  - `ResetRequired` when the provider's history no longer reaches the
    subscriber's position.
  `state` is the subscriber's bootstrap state when it has one. A volatile
  subscriber's state refuses writes; check `state.durability()` before
  relying on it.
- Refuse a saved handover that does not match the provider's binding, or
  that disagrees with the subscriber's progress, rather than silently taking
  a new snapshot (`../sqlite-common/src/capture/snapshot.rs`,
  `SqliteSnapshot::prepare_for`).
- `has_pending_snapshot` is `true` only when preparation found work that
  needs a snapshot after a completed bootstrap. Every provider here returns
  `false`.
- `snapshot(state)` writes the handover intent to `state` before it creates
  anything external (a slot, a marker), so a crash leaves a record of what to
  clean up (`../sources/postgres/src/bootstrap/snapshot.rs`, the write of
  `Handover` before `export_snapshot`). After a subscriber reset, `state`
  holds only an unfinished intent: the Host clears a completed handover with
  the state the reset discards, so a provider needs no reset check of its
  own.
- `complete_snapshot` returns the watermarks known only after the stream
  closed: for a paired provider, the source position the source resumes
  from, as a source-driver watermark (`source_id` and `position`, at most
  65,536 bytes) on the served stream
  (`../sqlite-common/src/capture/snapshot.rs`, `SqliteSnapshot::watermark`).
  At most one watermark per source or stream, and at most 4,096.
- `completion_state` returns the final handover state, or `None`.
- `recovery_reader` returns the progress reader the provider was given,
  unchanged, or `None` when it was given none. The SDK checks it.

## Pairing

A paired family has three parts: the protocol, in the system's `*-common`
crate; the source factory, which declares and implements the coordination;
and the bootstrap crate's `PairedBootstrapFactory`.

- The bootstrap crate publishes `PairedBootstrapFactory::new(kind, protocol)`
  and nothing else for the kind (`sqlite/src/coordinated.rs`,
  `coordinated_factory`). The provider itself is implemented by the source
  library and its `*-common` crate.
- The source factory declares `HostServices::bootstrap_coordination` with
  `source_progress`, returns its `SourceBootstrapCoordination` from
  `Factory::bootstrap_coordination`, and offers `BootstrapCoordination` in
  `declare` for every configuration whose coordinator can serve a paired
  provider. A setting that makes the source wait for the coordinated
  snapshot (`coordinatedSnapshot: true`, `startFrom: snapshot`) makes the
  offer `required` (`../sources/sqlite/src/lib.rs`,
  `configuration_declaration`).
- `PluginSourceBootstrapCoordinator::protocol` equals the protocol the
  source declares; the Host refuses the source otherwise.
- The coordinator builds the source and every provider from the same
  creation request, so a provider uses the source's identity, stream,
  connection, table selection, keys, slot or barrier names and retention.
  Nothing the source owns is repeated in the provider's configuration. The
  coordinator connects with the source's current activation credentials,
  renewed first through the source's on-demand credentials when they are
  due (`../sources/mssql/src/component.rs`, `MsSqlSource::credential_source`).
- `create_source` refuses a request that is not the coordinator's own
  (`ensure_coordinated_request`). `open` refuses progress that is not a
  subscriber of the source (`../sources/sqlite/src/coordinator.rs`,
  `Coordinator::provider`).
- External state a paired provider creates for a session (a replication
  slot, a barrier marker) is named from the source's identity and belongs to
  the source, which erases it on its own erasing disposal. A provider never
  names such state from its own configuration.
- A source that takes no snapshot for a new subscriber (it starts from a
  configured position) offers the protocol without `required`, and its
  `open` returns `LiveStartProvider` (`../sources/postgres/src/coordinator.rs`).
- A paired provider receives `SourceBootstrapMetadata` (source, protocol,
  query, labels, catch-up request), never the source's configuration or
  kind.

## Catch-up

One coordinator serves every subscriber of its source, each with its own
progress. A source whose system keeps history it can read separately also
catches a returning subscriber up:

- The source declares `catch_up: true` in its offer; the coordinator returns
  `true` from `catches_up()` and implements `open_catch_up`, whose `after`
  is the subscriber's saved position.
- The provider's snapshot is the source's own changes after `after`, in the
  source's order, as the source emitted them; its completion watermark is
  the position the read reached. A source that emits whole transactions
  replays whole transactions, without label selection (MySQL).
- `prepare` returns `ResetRequired` when that history is gone, so only that
  subscriber resets or fails, as its recovery policy says.
- Read on a session of its own, so the source's live stream and its other
  subscribers are not delayed: a temporary copy of the PostgreSQL slot, a
  second MySQL binary log reader, the SQL Server change tables, the SQLite
  journal.

A persistent subscriber of a source that keeps a progress view must be able
to catch up: the source re-reads its live stream (`rereads`), or the
subscriber reaches a provider paired through the offered protocol by the
source's `bootstrap` input. Otherwise the graph refuses the data edge
(`CatchUpUnavailable`).

## Owned work and stop

- Construction is configuration only: no I/O, no clock-dependent result, no
  worker, no secret resolution beyond validation.
- A provider that reads outside its operations owns that work with a
  `SnapshotWorker`: one run at a time, each with its own cancellation, which
  the snapshot stream cancels when it is dropped (`http/src/snapshot.rs`,
  `Reader`'s `Drop`). The stream checks that its run is still current, so a
  stale stream never reads, cancels or joins a later run
  (`sqlite/src/snapshot.rs`, `Reader::ensure_run`). Use `spawn_blocking` for
  a blocking client.
- Serialize `snapshot`, the stream's final join and `stop` with one lock, so
  a stop cannot race the end of a run.
- `stop` cancels the run, joins it and returns success only when nothing the
  provider owns is still running. A join that times out keeps the worker
  owned and fails; a later `stop` completes it.
- A run's own failure is reported once: the stream yields it, and
  `SnapshotWorker` logs it. `stop` does not return it again:
  `SnapshotWorker::stop` cancels and joins the run, logs its failure or
  panic at debug level, and returns only a failure of stopping, a worker
  still running at the deadline (`http/src/snapshot.rs`,
  `HttpBootstrapProvider::stop`).
- Cleanup that retries against an external system waits on
  `SnapshotWorker::cleanup_retries`, which every cancel notifies, so a later
  stop starts the attempt in flight again
  (`../mysql-common/src/capture/snapshot.rs`).
- A provider whose stream owns every resource it uses says in a comment why
  its `stop` has nothing to do.

## Errors and observability

- Return `anyhow` errors with context naming what failed. Keep the cause.
- A history that no longer reaches the subscriber's position is a
  preparation answer (`ResetRequired`), not an error. A paired provider
  that cannot answer a catch-up fails with `CatchUpFailure`.
- No panics in library code: the crate root carries the workspace's
  `#![cfg_attr(not(test), warn(clippy::expect_used, ...))]` block. A constant
  `NonZero*` default is built in `const { … }`.
- Log through the `log` facade (`drasi_plugin_sdk::log`, or the `log` crate).
  Never install a logger or write to stderr. Operations and `SnapshotWorker`
  runs log in the session's telemetry scope, and a failed run is logged
  under the worker's name, so do not log an error you also return. Log a
  degraded result once, as a warning (`postgres-snapshot`: a table without a
  key).

## Packaging

- The package is `drasi-bootstrap-provider-<name>` and provides kinds of the
  role bootstrap provider only (`check_package_role`).
  `[package.metadata.drasi-plugin]` declares `abi-version` and `name`
  (`bootstrap-provider-<name>`); the crate type is `["lib", "cdylib"]`, with
  a `dynamic-plugin` feature that gates `export_plugin!(plugin())`.
- `lib.rs` holds the kind constants, the factories, `plugin()` and the
  export; `config.rs` the configuration and `definition()`; `snapshot.rs`
  the provider; optionally `coordinated.rs` the paired factory. Test sets
  larger than a few cases go in `tests.rs` or `<module>/tests.rs`.
- Each kind has a constant `<NAME>_KIND`, where `<NAME>` is the kind's name
  in upper snake case (`POSTGRES_SNAPSHOT_KIND`, `SQLITE_COORDINATED_KIND`);
  a crate with two kinds of the same name in different roles adds the role
  (`MOCK_BOOTSTRAP_PROVIDER_KIND`). A database factory
  is `<System><Name>Factory` (`MsSqlSnapshotFactory`), its configuration
  `<System>BootstrapConfig` and its provider `<System><Name>`
  (`MsSqlSnapshot`). Any other factory is `<Name><Role>Factory`
  (`HttpBootstrapProviderFactory`) and its provider `<Name>BootstrapProvider`
  ([identifiers](../../docs/identifiers.md#factory-kinds)).
- `plugin()` returns `PluginDefinition::new_with_bootstrap(PLUGIN_ID,
  version, Vec::new(), factories, vec![GraphChangeCodec::schema()])`.
- Export the kind constants, the factories, `plugin()`, the configuration
  type and `definition()`, and a provider type that Rust callers can build
  directly. Do not re-export SDK or shared-crate items.

## Tests

**Standalone kit.** Every unpaired factory runs
`drasi_plugin_sdk::testing::BootstrapConformance` (feature `test-support`)
on both Tokio flavours. `BootstrapConformance::new(&factory)` refuses a
factory whose metadata declares a pairing ("a paired kind runs
PairedBootstrapConformance"). Its sessions are for one subscriber in the
graph scope of `testing::host::scope()` (instance `conformance-instance`,
graph `conformance-graph`, generation 1). In the `ServedSource` namespace a
session serves `BootstrapConformance::served()`: a fixed source ID and the
stream `conformance/out`. When the metadata declares `source_progress`, the
subscriber's progress is bound from the kit's `TestHost`;
`.with_host(TestHost)` replaces it, for example to bind a progress view the
test keeps (`TestHost::with_progress`).

| Scenario | Checks |
|---|---|
| `declaration(&[config, ...])` | the schema is valid, camelCase and every field described; each configuration passes the schema, `validate_description` accepts its description, and a created provider has the declared completion and returns exactly the progress reader it was given |
| `refusals(&[(config, Some(setting)), ...])` | `describe` and `create` refuse each configuration alike, and `describe` names the setting (`None` checks only that both refuse) |
| `relation_keys(&base)` | `source`, `stream` and `labels`, which the graph relation supplies, are refused as strings |
| `session_requirements(&config)` | `create` refuses a request without the subscriber's scope and, in the `ServedSource` namespace, a session without a served source |
| `snapshot(config, &[SnapshotExpectation { labels, records }])` | for each session's labels: records on the served stream, numbered from 1, in the served source's namespace, carrying only requested labels, as many as expected; a quiescent provider returns no watermarks; a durable one prepares `Ready` and completes with at most 4,096 watermarks, at most one per source or stream, each a source position or an output cursor and never both, and its `completion_state` is written to a `TestBootstrapState::persistent()` (`current()` reads it); `stop` succeeds twice and the provider serves the same snapshot again |
| `dropped_stream(config, records)` | after a stream dropped at its first record, `stop` succeeds and the provider serves a whole snapshot |
| `changes(&base, &cases)` | each setting's change class from a table of JSON pointers (`assert_bootstrap_changes`); it panics on a mismatch instead of returning an error |

**Paired kit.** A paired kind runs
`testing::PairedBootstrapConformance::new(&paired, &SourceFactory, source_id)`
in the source crate, where its coordinator lives, with `paired` built there
by `PairedBootstrapFactory::new(kind, protocol)`; or in the bootstrap crate's
tests against its own `coordinated_factory()`, with the source as a
dev-dependency only (`github/tests/conformance.rs`). It binds no `TestHost`:
the source's progress is a `TestSourceProgress` port view in the
conformance graph.

| Scenario | Checks |
|---|---|
| `declaration(&source_config)` | the paired factory takes no configuration, binds source progress, declares its protocol and a durable completion in the served namespace; the source declares coordination with progress, offers the same protocol, and its coordinator implements it and catches up exactly when the offer says so (else `open_catch_up` answers `Unsupported`) |
| `coordinator_rules(&source_config)` | the coordinator builds the source from its own request, refuses another request, and refuses progress of another graph |
| `session(&source_config, &[SnapshotExpectation])` | with the source built through the coordinator and initialized, each subscriber's provider returns its progress reader, prepares `Ready`, reads records on the source's stream in its namespace, numbered from 1 and labelled as requested, completes with bounded watermarks and stops; the source is then disposed and the coordinator stopped |
| `handover(&source_config, &probe)` | the Host's sequence: a subscriber's coordinated snapshot, its completion published in the source's port view, then the source starts and an offered event reaches its output; the source is then stopped, disposed with erasure, and the coordinator stopped |

```rust
let suite = BootstrapConformance::new(&MySnapshotFactory)?;
suite.declaration(&[config.clone()])?;
suite.refusals(&[(json!({"path": ""}), Some("path"))])?;
suite.relation_keys(&config)?;
suite.session_requirements(&config)?;
suite.snapshot(config.clone(), &[SnapshotExpectation { labels: None, records: 3 }]).await?;
suite.dropped_stream(config, 3).await?;
```

The references are `sqlite-snapshot` (`sqlite/src/tests.rs`
`conformance`), `http` with a loopback server (`http/src/tests.rs`
`conformance`), and `sqlite-coordinated` with its source
(`../sources/sqlite/src/tests.rs` `journal_conformance`). A provider of a
database server runs the scenarios that need no server in its unit tests
and `snapshot` and `dropped_stream` in its container suite, and says so in
one comment (`mysql/src/tests.rs` `conformance`, `mysql/tests/container.rs`).

**Rules no kit checks.** Each crate covers these in its own tests, where the
rule applies to it:

- `describe` is pure: it does no I/O and gives the same answer for the same
  configuration ([`describe`](#describe)).
- A durable provider writes its handover intent to `state` before it
  initializes anything external ([Durable providers](#durable-providers)).
- A saved handover that does not match the provider's binding, or disagrees
  with the subscriber's progress, is refused, not replaced by a new snapshot
  ([Durable providers](#durable-providers)).
- Catch-up replays the source's changes after the saved position, and
  `prepare` answers `ResetRequired` when that history is gone
  ([Catch-up](#catch-up)).
- A record that exceeds a size bound fails the snapshot instead of being
  truncated ([Snapshots](#snapshots)).
- The whole snapshot has a deadline, and a read that passes it fails
  ([Snapshots](#snapshots)).
- Retried cleanup waits on `SnapshotWorker::cleanup_retries`, so a later
  `stop` starts the attempt in flight again
  ([Owned work and stop](#owned-work-and-stop)).

Each crate also covers, in unit tests that need no external system:

- the exported library (`ExportedPlugin::new(plugin()?)`);
- published defaults equal to the parsed defaults, an unknown key refused at
  the top level and in a nested object, and the secret fields;
- for an owned reader that runs without an external system: a stale stream
  cannot cancel or join a later run, `stop` does not report a failed run
  again, and a blocking reader's timed-out stop keeps the worker
  (`sqlite/src/snapshot/tests.rs`, `http/src/snapshot.rs`).

Run the unit tests also with `--features dynamic-plugin`
(`make test-dynamic-plugins`). Test the real system in ignored container
suites. Graph-level
binding checks are covered in drasi-lib
(`lib/tests/recovery/bootstrap_binding.rs`) and in drasi-contracts
(`components/contracts/src/component/description/tests.rs`).

## Documentation

Each crate contains:

- `README.md`: what each kind does, its consistency guarantee (what the
  snapshot promises about concurrent writers), how it selects by labels,
  how it owns and stops its work, how it fails, what the external system
  must provide, and its limitations;
- `CONFIGURATION.md`: the kinds with their implementation and configuration
  versions; every field with its type, default, change class and meaning;
  an example definition; and the declared completion, pairing, progress
  binding, namespace and identity of each kind;
- crate-level `//!` documentation and doc comments on public items.

## Checklist

Declaration

- [ ] The metadata is built with `BootstrapFactoryMetadata::new`;
  `independent_state` is declared exactly when opening a provider is a
  read-only point in time.
- [ ] `describe` is pure, parses the whole configuration with the function
  `create` uses, and refuses what `create` would refuse from configuration.
- [ ] Refusals of one setting are `ConfigurationRefusal`s naming it; a rule
  that reads a secret names the secret's setting.
- [ ] The declared completion is the provider's trait; a paired or
  progress-bound provider is durable; the namespace is declared.
- [ ] `identity` is declared when element IDs depend on settings the served
  source must share.
- [ ] Every field is marked at its declaration: `state` for what decides the
  starting state, `runtime` for everything else; shared options keep their
  crate's marks.

Configuration

- [ ] One flat camelCase object; a nested object only where flat cannot
  express the structure; `deny_unknown_fields` at every level.
- [ ] No served source, stream, labels or paired-source setting is
  configurable; a paired kind takes no configuration.
- [ ] Every field is described and every published default equals the
  parser's.
- [ ] Shared connection settings come from the `*-common` crate's option
  list and types, not a copy or a name filter; own fields are split off
  before the shared type parses the rest; a key outside the schema, such as
  a source-only setting, is refused at that key.
- [ ] Label bounds are upper bounds; each secret field is marked and held in
  `SecretString`.

Sessions and snapshots

- [ ] The served source and stream come from `session.served()?`; element
  IDs and values come from the shared crate the source uses.
- [ ] Only requested labels are read, within the configured bound; no
  request selects everything, an empty one nothing.
- [ ] `create` refuses a request without the subscriber scope it requires; the provider keeps no scope check of its own.
- [ ] Records are encoded on the served stream, numbered from 1, streamed
  through a bounded channel, and size-bounded without truncation.
- [ ] The snapshot has a deadline; a failed, cancelled or partial read never
  completes.

Durable and paired providers

- [ ] `prepare` answers `Ready`, `RefreshVolatile` or `ResetRequired`, and
  refuses a mismatched handover.
- [ ] Handover intent is written before external initialization; the final
  state is returned by `completion_state`, the resume position by
  `complete_snapshot`.
- [ ] `recovery_reader` returns the reader the provider was given.
- [ ] A paired kind is a `PairedBootstrapFactory`; the source declares and
  implements coordination with the same protocol and builds every provider
  from its own request.
- [ ] Session-created external state is named from the source's identity and
  erased by the source.
- [ ] Catch-up, where offered, replays the source's changes after the saved
  position on a separate session and answers `ResetRequired` when they are
  gone.

Owned work

- [ ] Construction does no I/O and starts nothing.
- [ ] Owned reads run in a `SnapshotWorker`; a dropped stream cancels its
  run and a stale stream cannot affect a later run.
- [ ] `stop` succeeds only when nothing owned runs and keeps a timed-out
  worker; it does not report a run's failure again; retried cleanup waits
  on `cleanup_retries`.

Errors, packaging and documentation

- [ ] Errors carry context; no panics in library code; logs go through
  `log`, once.
- [ ] The package, metadata, features, module layout and names follow
  Packaging; only the listed items are exported.
- [ ] An unpaired factory runs `BootstrapConformance` (`declaration`,
  `refusals`, `relation_keys`, `session_requirements`, `snapshot`,
  `dropped_stream`, `changes`); a paired kind runs
  `PairedBootstrapConformance` (`declaration`, `coordinator_rules`,
  `session`, `handover`) in its source crate or, against its own factory,
  in its bootstrap crate; the rules no kit checks and
  the other unit tests in Tests exist and pass, also with
  `--features dynamic-plugin`.
- [ ] `README.md` and `CONFIGURATION.md` cover the listed topics.
