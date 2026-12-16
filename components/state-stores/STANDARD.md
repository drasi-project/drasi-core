# State store standard

This is the guide to writing a state store: a `StateStoreFactory` and the
`drasi_core::graph::StateStore` it creates. It applies to every crate in this
directory. The RocksDB state store (`drasi-state-store-rocksdb`, `rocksdb/`) is
the reference implementation of a local, persistent store;
`drasi-state-store-garnet` (`garnet/`) is the server-backed one. The developer
guide teaches the same material by example in
[Write a state store](../../lib/docs/developer-guide/README.md#write-a-state-store).

A state store keeps the state of the components, pipes and journals that a
graph definition binds to it. A definition declares its state stores under
`stateStores` and selects one with `stateStore`. Every state store offers two
storage services:

- `indexedState`: state kept in structures the store maintains, such as the
  element, result and future indexes, retained output and journals of
  Continuous Queries, stateful continuous models and `qos` and `retained`
  pipes;
- `keyValueState`: values kept by key, such as a component's own state, a
  source's progress, a subscriber's input progress and a delivery reaction's
  delivery progress.

A state store is a resource, not a graph component: it has no lifecycle hooks,
ports or Host services. It is linked into the Host and never crosses the
plugin ABI.

## What you implement

| Item | Path | What it is for |
|---|---|---|
| `StateStoreFactory` | `drasi_plugin_sdk` (feature `state-stores`) | The factory. `metadata` and `create` are required; `validate` and `declare` have defaults, and a state store implements both |
| `StateStoreRequest` | `drasi_plugin_sdk` | One construction: the `ProviderCreateRequest` (implementation, `configuration_version`, resolved `configuration`, `ProviderScope`) and the Host's `storage_root` |
| `ProviderFactoryMetadata` | `drasi_plugin_sdk` | The published declaration: `new(implementation, ResourceRole::StateStore, configuration_version, &schema)`, then `with_kind_capabilities`, and `with_fingerprint_version` when the fingerprints change meaning |
| `implementation` | `drasi_plugin_sdk::implementation(kind)` | The kind's `ImplementationIdentity` (version `"1"`); the definition fills in the plugin's provenance |
| `KindCapabilities::state_store` | `drasi_contracts` | The kind's lists: provides `indexedState` and `keyValueState`, may provide `persistence` |
| `state_store_claims`, `state_services`, `storage_claims` | `drasi_contracts` | What a store of a given `StorageDurability` provides |
| `Schema`, `Field`, `ValueType` | `drasi_plugin_sdk::config` | The configuration schema and its marks (`change`, `location`, `secret`, `default`, `default_description`, `minimum`, `allowed`) |
| `ConfigurationRefusal` | `drasi_contracts` | A refusal that names its setting (`ensure`, `at`; tests read it back with `of`) |
| `PluginDefinition::new_with_providers`, `ProviderFactory::StateStore` | `drasi_plugin_sdk` | Publishing the factory |
| `StateStore` | `drasi_core::graph` | The store. `create_indexes` and `durability` are required; `inventory` and `erase_owner` have defaults that a persistent store replaces; `transaction_group` and `state_store_dependency` keep their defaults |
| `IndexBundle`, `BundleResource`, `TransactionDomain` | `drasi_core::graph` | One owner's resources: `IndexBundle::try_new(set, domain, checkpoint, outbox, live_results)`, each output resource `BundleResource::participating` in the bundle's domain, then `with_cleanup` and `with_durability` |
| `IndexSet` and the index traits | `drasi_core::interface` | `ElementIndex`, `ElementArchiveIndex`, `ResultIndex` (`AccumulatorIndex` and `LazySortedSetStore`), `FutureQueue`, `SessionControl`, `CheckpointStore`, `OutboxWriter`, `LiveResultsWriter` |
| `BundleCleanup` | `drasi_core::graph` | Ownership of a bundle's outstanding work: `cancel`, `shutdown`, `quiesce` |
| `BlockingScope`, `ScopedIndex` | `drasi_core::graph` | A ready-made owner of that work: `ScopedIndex::new(resource, scope)` runs every call of an index, session or output resource in the scope (`BlockingScope::run_async`); `BlockingScope::run` runs blocking work there; `BlockingScope` implements `BundleCleanup` |
| `StorageDurability` | `drasi_core::interface` | Which failures committed data survives: `VOLATILE`, `UNKNOWN`, `LOCAL_PROCESS_RESTART` |
| `StorageOwner`, `StoreInventory` | `drasi_core::graph` | What `inventory` returns: `Listed { owners, unmapped }` or `Unlisted` |
| `StorageScope` | `drasi_core::interface` | A graph scope; `component_key` names an owner's partition |
| `IndexError` | `drasi_core::interface` | Every store operation's error |
| `storage_keys::owner_of` | `drasi-state-store-common` | Reads a scope and owner back from a partition name, for `inventory` |

## Lifecycle

A state store has no hooks of its own. This is the order in which the Host
and DrasiLib call it, and what it must do at each point.

1. **Definition.** `plugin()` builds the `PluginDefinition`.
   `PluginDefinition::new_with_providers` checks the metadata: the kind is
   `<publisher>.state-store/<name>` and the package may provide it, every
   schema key is lowerCamelCase and described, and the kind's lists are valid.
   It adds what the laws of the capability set imply to the published lists:
   a kind that may provide `persistence` may require `stableComponentIds`.
2. **Registration.** A Host links the definition with
   `PluginLibrary::from_definition`, which takes the state store factories out
   (`PluginDefinition::split_state_stores`) and registers each kind, with its
   `declare`, in DrasiLib's provider registry. `ExportedPlugin::new` refuses a
   definition that still holds one.
3. **Check.** When DrasiLib checks a definition (apply, preview, seeding) it
   calls `declare` with the values it can resolve then, secrets as
   placeholders, after filling a `temporary` store's location setting with a
   new subdirectory of the instance's temporary directory. The Host checks a
   store entry whose configuration holds no references with `validate`,
   without a `storage_root`. Both calls are pure: they build, open and connect
   nothing.
4. **Construction.** The Host calls `validate` again, then `create`, with the
   resolved configuration and its `storage_root`: `<root>/<instance>` for a
   Host instance, `<root>/<instance>/<graph>/<resource>` for a store a graph
   declares, and none for a `temporary` store or a Host without a root.
   `create` builds the store object from its configuration only; it opens no
   database and makes no connection. The Host then gives the store its kind's
   `provides` and `state_store_claims(store.durability())`, and refuses a
   store whose claims fall outside its kind's lists.
5. **Use.** The graph calls `create_indexes(graph_id, component_id)` for each
   owner it builds: a component's `processing`, `state`, progress and
   `delivery` slots, pipe and admission journals, and DrasiLib's own records.
   This is where the store opens or connects. The bundle belongs to that owner
   alone. When an operation's caller stops waiting, the graph cancels the
   bundle's cleanup and the bundle must be built again; when the owner stops,
   the graph shuts the cleanup down and drops the bundle.
6. **Pruning.** At every `DrasiLib::start` a background run calls `inventory`,
   then, for each owner that DrasiLib's records hold and its configuration no
   longer has, opens and shuts down that owner's bundle to check for undelivered
   data, and calls `erase_owner`.
7. **Retirement.** The Host drops the store when its resource is retired.
   There is no close call; dropping the last bundle releases what the store
   holds. DrasiLib removes a `temporary` store's directory at shutdown.

## Declaration

- Return `ProviderFactoryMetadata::new(drasi_plugin_sdk::implementation(KIND),
  ResourceRole::StateStore, CONFIGURATION_VERSION, &config::definition())`
  with the kind's lists (`rocksdb/src/provider/factory.rs`
  `RocksDbStateStoreFactory::metadata`). The kind is
  `<publisher>.state-store/<name>`; the SDK refuses any other role segment.
- Start the lists from `KindCapabilities::state_store()`. Add
  `Claim::component(Capability::TemporaryStorage)` as may-require when the
  schema marks a location (`rocksdb/src/provider/factory.rs`
  `kind_capabilities`); without a location the store cannot be `temporary`, as
  for Garnet.
- Implement `declare(configuration)`: parse the configuration as `create`
  does, build nothing, and return `drasi_contracts::state_store_claims` of the
  `StorageDurability` a store of that configuration will report. DrasiLib
  matches the definition with it before the store exists, and the Host
  matches the built store by `durability()`, so the two must agree. The SDK's
  default declares nothing beyond the kind's `provides`, which is wrong for a
  persistent store. A `temporary` store provides no `persistence` whatever
  `declare` returns: DrasiLib drops it. RocksDB always declares
  `LOCAL_PROCESS_RESTART`; Garnet declares what its `durability` setting says
  (`garnet/src/provider/factory.rs` `GarnetStateStoreFactory::declare`).
- Declare only what the store guarantees by its own construction or by an
  explicit setting. A server whose persistence the store cannot see is
  `UNKNOWN` until its configuration says otherwise (Garnet's `durability`).
- Mark each setting's change class with `Field::change`. Leave unmarked
  (`state`) what decides where the data is or what is kept: the directory, the
  server, the archive. Mark `runtime` what only changes how it is reached or
  what is declared about it: I/O options, memory budgets, write syncing,
  Garnet's `durability`. The store's fingerprints come from the marks
  (`ProviderFactoryMetadata::fingerprints`). Raise `with_fingerprint_version`
  only when the meaning of the fingerprints changes.

## Configuration

- One flat object. Keys are lowerCamelCase, every field is described, the
  schema refuses unknown keys, and each published default equals the parser's.
- Keep the schema and the parser together in `provider/config.rs`: the schema
  in `definition()`, the parsed settings in `<Name>StateStoreConfig::parse`
  (`rocksdb/src/provider/config.rs`, `garnet/src/provider/config.rs`).
  `validate`, `declare` and `create` all call `parse`, so the three agree.
  `parse` adds only the rules the schema cannot express and refuses with a
  `ConfigurationRefusal` naming the setting.
- Mark the setting that names the store's location with `Field::location()`
  (RocksDB's `path`). DrasiLib fills it for a `temporary` store and refuses a
  definition that writes it there.
- With a `storage_root`, resolve a relative location against it and refuse an
  absolute one. Without one, use the location as given. Refuse
  parent-directory components in every case, and create a missing directory
  rather than requiring it (`RocksDbStateStoreFactory::create`).
- A credential is its own top-level `Field::secret()` field, never part of the
  location or server address. Secrets never enter fingerprints, so a location
  inside a secret would hide a change of where the data is. No state store has
  a credential field yet; Garnet's `connectionString` URL can carry a password,
  and its README says how to supply it.
- A setting that sizes something the Host shares (RocksDB's
  `memoryBudgetBytes`) defaults to the factory's shared object and is
  `runtime`. Because the Host constructs the factory, the factory may hold such
  objects: `drasi_state_store_rocksdb::provider::plugin_with(budget)` gives every store without
  its own `memoryBudgetBytes` the Host's `RocksDbMemoryBudget`.
- Bump `CONFIGURATION_VERSION` when the schema changes incompatibly; the Host
  refuses a request of another version (`ProviderCreateRequest::validate`).

## The store

| Method | What it must do |
|---|---|
| `create_indexes(graph_id, component_id)` | Validate the graph scope, open or connect, and return one owner's `IndexBundle` in the scope `StorageScope::new(NAMESPACE).nested(&StorageScope::new(graph_id))`. Two owners, or one owner in two graphs, never share a partition |
| `durability()` | The `StorageDurability` of committed data. It equals what `declare` used for this configuration and what every bundle carries (`with_durability`) |
| `inventory()` | The owners the store holds data for, and in `unmapped` the partitions whose owner it cannot tell |
| `erase_owner(owner)` | Erase everything the owner holds in this store; idempotent; refused while the owner's data is open in this process |
| `transaction_group()`, `state_store_dependency()` | Keep the defaults. They are for an actual shared session or a declared wrapper, never inferred from matching paths |

### Bundles

- Build the bundle over one session: every index, the checkpoint store, the
  outbox and the live result writer share one `SessionControl`, the bundle's
  `TransactionDomain` is that control, and each output resource is
  `BundleResource::participating` in it. `atomic_result_transaction` then
  succeeds, which durable outputs, durable pipes and durable middleware
  require. A store that cannot commit them together must not declare
  `persistence`.
- A persistent store's checkpoint store reports `is_persistent()`.
- Give every bundle a `BundleCleanup` (`with_cleanup`). Work that can outlive
  a cancelled await (a blocking task, a command already sent to a server) is
  owned by it: `cancel` stops new submissions, `quiesce` awaits what was
  submitted, and `shutdown` does both and discards an uncommitted session.
  Wrapping each resource in `ScopedIndex` over one `BlockingScope` gives this;
  the cleanup owner wraps the scope and the session
  (`rocksdb/src/provider/session.rs` `ScopedSession`,
  `garnet/src/provider/session.rs` `SessionCleanup`). Durable pipes, shared
  storage, time merge, durable middleware and delivery progress refuse a
  bundle without one.
- Never block the async executor: run blocking I/O on Tokio's blocking pool
  (`spawn_blocking`, as every RocksDB index does, or `BlockingScope::run`)
  inside the bundle's scope.
- Name partitions so they cannot collide. Use `StorageScope::component_key`
  of the graph scope and owner as the partition name: a RocksDB database
  directory, the hash tag of every Garnet key. Hash a name too long for a
  path segment or key, and record the mapping so that `inventory` can still
  name the owner (`rocksdb/src/owners.rs`).
- Record a storage format and refuse data written in another one
  (`garnet/src/storage_format.rs` `ensure_current`). RocksDB also records
  each database's scope and owner and refuses to open it for another
  (`rocksdb/src/storage_format.rs` `verify_database`).

### Inventory and erasure

A store whose data survives a process restart implements `inventory` and
`erase_owner`. The defaults return `StoreInventory::Unlisted`, so nothing in
the store is ever pruned, and refuse with `IndexError::NotSupported`.

- `inventory` lists every partition of the store's own namespace as
  `StorageOwner { scope: graph_id, owner }`, reading partition names back with
  `drasi_state_store_common::storage_keys::owner_of`. It skips another
  namespace's partitions and data that is not the store's at all, reports in
  `unmapped` a partition of its own format whose owner it cannot read, and
  opens no owner's data (`RocksDbGraphStateStore::inventory`,
  `GarnetGraphStateStore::inventory`).
- `erase_owner` deletes the owner's whole partition, auxiliary output
  partitions included. It succeeds when there is nothing to delete, and it
  refuses (`IndexError::Other`, `ErrorKind::ResourceBusy`) while a bundle of
  this process holds the partition: RocksDB tracks its open directories
  (`rocksdb/src/plugin.rs` `erase_database`), Garnet its open partitions
  (`garnet/src/owners.rs` `Open`). An erase cut short leaves the owner listed,
  so the next pruning run finishes it.
- DrasiLib erases only owners its own records say the instance created and
  its configuration no longer has, so another instance's data in a shared
  store is never touched, and it keeps an owner whose admitted or delivered
  data is unfinished. The store does not repeat those checks.

## Errors and observability

- Return `IndexError`. A failure to reach the backend is
  `IndexError::ConnectionFailed` (`IndexError::connection_failed`) or
  `IoError`, which the graph retries; undecodable or inconsistent data is
  `CorruptedData` and an unsupported operation `NotSupported`, which are
  terminal; anything else is `Other`, which the graph classifies by its
  source (a transient `std::io::Error` kind is retried).
- No message, log record or error carries a credential.
- Log through the `log` facade, once, at the layer that decides. The graph
  and DrasiLib report the failures a store returns and the outcome of
  pruning, so the store never logs a failure it returns. It logs what it
  decides itself: `warn` for a fault it recovers from (a Garnet session state
  dropped with uncommitted writes discards them), `debug` or `trace` for
  detail.
- No panics in library code: the crate root carries the workspace's
  `clippy::expect_used`/`panic`/`unreachable` set, an invariant `expect`
  carries `#[allow(clippy::expect_used)]` and an `// INVARIANT:` comment, and
  every `unsafe` block starts with a `// SAFETY:` comment
  (`rocksdb/src/session_state.rs` `begin`). Poisoned locks go through
  `drasi_contracts::sync`.

## Packaging and layout

- Publish the factory from `provider::plugin()` with
  `PluginDefinition::new_with_providers(env!("CARGO_PKG_NAME"),
  env!("CARGO_PKG_VERSION"), vec![ProviderFactory::StateStore(…)])`. A store
  whose factory holds a Host object also offers a constructor taking it
  (`provider::plugin_with`).
- Name the package `drasi-state-store-<name>`. It has no
  `[package.metadata.drasi-plugin]`, no `dynamic-plugin` feature and no
  `cdylib`: it is published as a Rust crate, not as a loadable plugin.
- Depend on `drasi-plugin-sdk` with the `state-stores` feature and on
  `drasi-core`, whose traits the store implements; never on `drasi-lib`.
  Share stored formats between stores through `drasi-state-store-common`.
- Lay the crate out as `lib.rs` (crate documentation, the crate-root lints,
  modules and re-exports), `provider.rs` (the `StateStore`,
  `<Name>GraphStateStore`), `provider/factory.rs` (the kind constant,
  `CONFIGURATION_VERSION`, `plugin()` and `<Name>StateStoreFactory`),
  `provider/config.rs`, `provider/session.rs` (the cleanup owner) and
  `owners.rs` (inventory and erasure), beside the index implementations. A
  module with children is `foo.rs` beside `foo/`, never `foo/mod.rs`, and
  production code has no `#[path]`.

## Tests

The SDK has no conformance kit for state stores. Each crate covers:

- `declare` for each durability its configuration can select, equal to
  `state_store_claims` of the built store's `durability()`, and admitted by
  the kind's lists (`every_configuration_declares_persistence`,
  `persistence_is_declared_only_by_configuration`);
- the published lists, with the laws applied
  (`the_kind_may_provide_persistence_and_may_require_a_temporary_directory`);
- the change class of each setting (`ProviderFactoryMetadata::fingerprints`
  and `change_from`), and for a setting that may be given as a secret, that
  its value never moves them;
- `validate` and `declare` refusals, each naming its setting, and for a store
  with a location a parent-directory and an absolute location;
- isolation: two owners, and one owner in two graphs, never see each other's
  data (`one_owner_in_two_graphs_has_two_partitions`);
- `inventory` listing owners of two graphs, hashed owners where the store
  hashes, skipping another namespace and reporting `unmapped` partitions; and
  `erase_owner` removing exactly one owner, idempotently, and refusing an open
  one (`inventory_lists_plain_and_hashed_owners_and_erase_removes_only_one`,
  `inventory_lists_owners_and_erase_removes_exactly_one`);
- that a cancelled bundle refuses new work and shuts down
  (`a_cancelled_bundle_refuses_new_work_and_shuts_down`);
- commit and rollback of every bundle resource together, and reopening a
  persistent store after it is dropped (`rocksdb/tests/result_transactions`,
  `garnet/tests/resources.rs`);
- the query engine's shared suites over the store's indexes: the
  `shared_tests::use_cases` scenarios through `QueryTestConfig`,
  `shared_tests::index::{future_queue, output}`,
  `shared_tests::temporal_retrieval` and `shared_tests::sequence_counter`
  (`rocksdb/tests/scenario_tests.rs`, `garnet/tests/scenario_tests.rs`).

A test that needs a server is `#[ignore]`d with its reason and starts a
container (`shared_tests::redis_helpers`). The Host SDK's definition corpus
covers a `temporary` store and the location DrasiLib fills
(`components/host-sdk/tests/definition_corpus`).

## Documentation

- `README.md` says where the data lives, what survives which failure, how
  inventory and erasure behave, and anything an operator must configure for
  the declared guarantee to hold.
- `CONFIGURATION.md` lists every field with its type, default, change class
  and meaning, the kind's capabilities, and an example `stateStores` entry.

## Checklist

- [ ] The kind is `<publisher>.state-store/<name>`, built with
      `drasi_plugin_sdk::implementation`, and the package is
      `drasi-state-store-<name>`.
- [ ] The lists start from `KindCapabilities::state_store()`, with
      `temporaryStorage` may-require exactly when the schema marks a location.
- [ ] `declare` parses as `create` does, is pure, and returns
      `state_store_claims` of the durability the built store reports;
      `durability()`, `declare` and every bundle's `with_durability` agree.
- [ ] The store declares only what it guarantees itself or what an explicit
      setting states; a server it cannot inspect is `UNKNOWN` by default.
- [ ] Every setting is described and lowerCamelCase, defaults equal the
      parser's, and each is marked `state` (unmarked) or `runtime` by what it
      changes; `with_fingerprint_version` changes only with the fingerprints'
      meaning, and `CONFIGURATION_VERSION` only with an incompatible schema.
- [ ] `definition()` and `<Name>StateStoreConfig::parse` live in
      `provider/config.rs`; `validate`, `declare` and `create` all use
      `parse`, and its refusals name their setting.
- [ ] The location setting is `Field::location()`; a relative location is
      resolved against `storage_root`, an absolute one refused when there is
      a root, parent-directory components always refused, and a missing
      directory created.
- [ ] A credential is a top-level `Field::secret()` field, never part of the
      location or server address.
- [ ] A setting sizing an object the Host shares defaults to the factory's
      object and is `runtime`.
- [ ] `create` opens and connects nothing; `create_indexes` does.
- [ ] Each owner in each graph gets its own partition named by
      `StorageScope::component_key` in the store's namespace; a hashed name's
      owner is recorded; a storage format is recorded and another refused.
- [ ] Every bundle shares one session domain with all three output resources
      participating, a persistent store's checkpoint store reports
      `is_persistent()`, and the bundle carries a `BundleCleanup` owning its
      outstanding work.
- [ ] Blocking I/O runs on the blocking pool inside the bundle's scope, never
      on the async executor.
- [ ] A persistent store implements `inventory` (own namespace only,
      `unmapped` for unreadable partitions, no owner's data opened) and
      `erase_owner` (the whole partition, idempotent, refused while open).
- [ ] `transaction_group` and `state_store_dependency` keep their defaults.
- [ ] Errors are `IndexError`, with backend connection failures as
      `ConnectionFailed`; no message carries a credential, and the store
      never logs a failure it returns.
- [ ] The crate root carries the no-panic lints; `INVARIANT:` and `SAFETY:`
      comments where required; poisoned locks go through
      `drasi_contracts::sync`; no `mod.rs`, no `#[path]`.
- [ ] `provider::plugin()` publishes the factory with
      `PluginDefinition::new_with_providers`; the crate follows the layout
      above, has no `drasi-plugin` metadata, `dynamic-plugin` feature or
      `cdylib`, and depends on `drasi-plugin-sdk` (`state-stores`) and
      `drasi-core`, never on `drasi-lib`.
- [ ] Tests cover `declare`, the lists, fingerprints, refusals, isolation,
      inventory and erasure, cleanup, commit and reopen, and the shared
      query-engine suites; server tests are ignored with a reason.
- [ ] `README.md` and `CONFIGURATION.md` say what the Documentation section
      requires.
