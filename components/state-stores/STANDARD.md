# State store standard

This guide states what a state store (a `StateStoreFactory` and the
`drasi_core::graph::StateStore` it creates) must do beyond compiling
against the plugin SDK. It applies to every crate in this directory.
`drasi-state-store-rocksdb` is the reference implementation of a file-backed store
and `drasi-state-store-garnet` of a server-backed one. The developer guide teaches
writing one in
[Write services and providers](../../lib/docs/developer-guide/README.md#write-a-state-store).

A state store keeps the data a graph definition declares under
`stateStores`: the indexes, results and retained output of the queries and stateful
continuous models on them, the journals of `qos` and `retained` pipes, and the
delivery progress of delivery reactions. It is a provider, not a graph
component, and it is linked into the host, never loaded from a library.

## Declaration

- The factory implements `StateStoreFactory` (the SDK's `state-stores`
  feature, which links `drasi-core`) and returns
  `ProviderFactoryMetadata::new(implementation, ResourceRole::StateStore, configuration_version, &schema)`.
  The kind follows `drasi.state-store/<name>`.
- The kind's lists provide `indexedState` and `keyValueState`
  (`KindCapabilities::state_store()`), name `persistence` as may-provide when
  some configuration survives a process restart, and `temporaryStorage` as
  may-require when the schema marks a location.
- `declare(configuration)` is pure: it builds, opens and connects nothing. It
  returns `persistence` exactly when a store of that configuration keeps its
  committed data across a process restart, and nothing more than the kind's
  lists allow. `drasi_contracts::state_store_claims(durability)` gives the answer
  for a declared `StorageDurability`. DrasiLib asks it when a configuration is
  checked; a `temporary` store still provides `indexedState` and `keyValueState`,
  but never `persistence`, whatever its underlying durability.
- The host computes the fingerprints from the schema's change marks. Leave
  unmarked what decides where the data is (the directory, the server, the
  key space); mark `runtime` what only changes how it is reached (buffers,
  budgets, I/O options).

## Configuration

- One flat object; lowerCamelCase keys, every field described, unknown fields
  refused, published defaults equal to the parser's.
- Mark the setting that names the store's location with `Field::location()`.
  DrasiLib fills it with a new directory for a `temporary` store and refuses a
  definition that writes it there.
- Resolve a relative path against `StateStoreRequest::storage_root`, the
  host's storage directory for the store, and refuse parent-directory
  components.
- A credential for a server is a top-level `Field::secret()` field.
- `validate` is pure and refuses with a `ConfigurationRefusal` naming the
  setting.

## The state store

| Method | Rule |
|---|---|
| `create_indexes(graph_id, component_id)` | Builds one component's isolated `IndexBundle` in that graph's scope, which the component owns exclusively. Two components, or one component in two graphs, never share a partition |
| `durability()` | The `StorageDurability` committed data has; it agrees with `declare` and with the bundles' own `with_durability` |
| `inventory()` | The owners the store holds data for, as `StorageOwner { scope, owner }`, and in `unmapped` the partitions whose owner it cannot tell. `StoreInventory::Unlisted` when it cannot list them, and then nothing in it is pruned |
| `erase_owner(owner)` | Erases everything one owner holds. Idempotent: an absent owner is already erased. Refuses an owner whose data is open in this process |
| `transaction_group()`, `state_store_dependency()` | Only for an actual shared session or a declared wrapper; never inferred from matching paths |

- DrasiLib prunes with `inventory` and `erase_owner`: it erases only owners
  its own records say the instance created and that are absent from its
  configuration, so another instance's data in a shared store is never touched. List
  only the provider's own namespace when several providers share a root.
- Name partitions so they cannot collide: hash an identifier too long for a
  path segment or key, as the RocksDB provider does, and record the mapping so
  that `inventory` can still name the owner.
- Work that can outlive a cancelled await is owned by a `BundleCleanup`:
  cancelling stops new submissions, and `shutdown` awaits what was submitted.

## Packaging

- Publish the factory through `provider::plugin()`, a
  `PluginDefinition::new_with_providers(…, vec![ProviderFactory::StateStore(…)])`.
  The library export refuses a state store; hosts link it with
  `PluginLibrary::from_definition`. Because the host constructs the factory,
  it may hold host objects, such as a memory budget its stores share.
- Name the package `drasi-state-store-<name>`.

## Tests

There is no conformance kit for state stores. Each crate covers:

- `declare` for each durability its configuration can select, and that it
  agrees with the provider's `durability()`;
- the change class of each setting (`ProviderFactoryMetadata::fingerprints`);
- `validate` refusals, each naming its setting, including parent-directory
  paths;
- isolation: two owners, and one owner in two graphs, never see each other's
  data;
- `inventory` listing plain and hashed owners, with `unmapped` partitions, and
  `erase_owner` removing exactly one owner, idempotently, and refusing an open
  one;
- reopening a persistent store after the provider is dropped, and a
  `temporary` store in the location DrasiLib fills.

## Documentation

`README.md` says where the data lives and what survives which failure;
`CONFIGURATION.md` lists every field with its default and an example
`stateStores` entry.
