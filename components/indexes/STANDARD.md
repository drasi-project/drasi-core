# State store standard

This guide states what a state store (a `StateStoreFactory` and the
`drasi_core::graph::StateStore` it creates) must do beyond compiling against
the plugin SDK. It applies to every crate in this directory.
`drasi-index-rocksdb` is the reference implementation. The developer guide
teaches writing one in
[Write services and providers](../../lib/docs/developer-guide/README.md#write-an-index-provider).

A state store keeps the state of the components and pipes a graph definition
binds to it. A definition declares its state stores under `stateStores` and
names one with `stateStore`. A state store offers two storage services:

- `indexedState` is state kept in structures the state store maintains: the
  indexes, results and retained output of Continuous Queries and other
  stateful continuous models, and the journals of `qos` and `retained` pipes.
- `keyValueState` is values kept by key: a component's own state, a source's
  progress, a subscriber's input progress and the delivery progress of
  delivery reactions.

A state store is a resource, not a graph component, and it is linked into the
host, never loaded from a library.

## Declaration

- The factory implements `StateStoreFactory` (the SDK's `state-stores` feature,
  which links `drasi-core`) and returns
  `ProviderFactoryMetadata::new(implementation, ResourceRole::StateStore, configuration_version, &schema)`.
  The kind is written `<publisher>.state-store/<name>`, for example
  `drasi.state-store/rocksdb`. The SDK refuses a kind whose role segment is not
  `state-store`.
- The kind's lists start from `KindCapabilities::state_store()`: `indexedState`
  and `keyValueState` as provided, and `persistence` as may-provide. The Host
  gives every state store both storage services and refuses one whose kind
  does not list them. Add `temporaryStorage` as may-require when the schema
  marks a location.
- `declare(configuration)` is pure: it builds, opens and connects nothing. It
  returns `persistence` exactly when a state store of that configuration keeps
  its committed data across a process restart, and nothing more than the
  kind's lists allow. `drasi_contracts::state_store_claims(durability)` gives
  the answer for a declared `StorageDurability`: the two storage services, and
  `persistence` when it applies. DrasiLib asks it when a configuration is
  checked. A `temporary` state store keeps its two storage services and never
  provides `persistence`, whatever it declares.
- Mark each setting's change class in the schema (`Field::change`). Leave
  unmarked what decides where the data is (the directory, the server, the
  key space); mark `runtime` what only changes how it is reached (buffers,
  budgets, I/O options). The SDK computes the state store's fingerprints from
  the marks (`ProviderFactoryMetadata::fingerprints`). No host reads a
  resource's fingerprints, so the crate's own tests are what holds them.

## Configuration

- One flat object; lowerCamelCase keys, every field described, unknown fields
  refused, published defaults equal to the parser's.
- Mark the setting that names the state store's location with
  `Field::location()`. DrasiLib fills it with a new directory for a
  `temporary` state store and refuses a definition that writes it there.
- `StateStoreRequest::storage_root` is the host's storage directory for the
  state store, when it has one: resolve a relative path against it and refuse
  an absolute one. Without it, use the path as given: a `temporary` state
  store gets none, because DrasiLib fills its location with a directory of
  its own, and neither does a host without a storage directory. `validate`
  never gets one. Refuse parent-directory components in every case.
- A credential for a server is a top-level `Field::secret()` field.
- `validate` is pure and refuses with a `ConfigurationRefusal` naming the
  setting.

## The state store

| Method | Rule |
|---|---|
| `create_indexes(graph_id, component_id)` | Builds one component's isolated `IndexBundle` in that graph's scope, which the component owns exclusively. Two components, or one component in two graphs, never share a partition |
| `durability()` | The `StorageDurability` committed data has; it agrees with `declare` and with the bundles' own `with_durability` |
| `inventory()` | The owners the state store holds data for, as `StorageOwner { scope, owner }`, and in `unmapped` the partitions whose owner it cannot tell. `StoreInventory::Unlisted` when it cannot list them, and then nothing in it is pruned. The default returns `Unlisted` |
| `erase_owner(owner)` | Erases everything one owner holds. Idempotent: an absent owner is already erased. Refuses an owner whose data is open in this process. The default refuses with `IndexError::NotSupported` |
| `transaction_group()`, `state_store_dependency()` | Only for an actual shared session or a declared wrapper; never inferred from matching paths |

- DrasiLib prunes with `inventory` and `erase_owner`: it erases only owners
  its own records say the instance created and that are absent from its
  configuration, so another instance's data in a shared state store is never
  touched. List only the state store's own namespace when several state
  stores share a root.
- Name partitions so they cannot collide: hash an identifier too long for a
  path segment or key, as the RocksDB state store does, and record the mapping
  so that `inventory` can still name the owner.
- Work that can outlive a cancelled await is owned by a `BundleCleanup`:
  cancelling stops new submissions, and `shutdown` awaits what was submitted.

## Packaging

- Publish the factory through `provider::plugin()`, a
  `PluginDefinition::new_with_providers(…, vec![ProviderFactory::StateStore(…)])`.
  The library export refuses a state store; hosts link it with
  `PluginLibrary::from_definition`. Because the host constructs the factory, it
  may hold host objects, such as a memory budget its state stores share.
- Name the package `drasi-state-store-<name>`: the role is written as a kind
  writes it. `drasi-index-rocksdb` and `drasi-index-garnet` keep their earlier
  names until they are renamed.

## Tests

There is no conformance kit for state stores. Each crate must cover:

- `declare` for each durability its configuration can select, and that it
  agrees with the state store's `durability()`;
- the change class of each setting (`ProviderFactoryMetadata::fingerprints`);
- `validate` refusals, each naming its setting, including parent-directory
  paths;
- isolation: two owners, and one owner in two graphs, never see each other's
  data;
- `inventory` listing plain and hashed owners, with `unmapped` partitions, and
  `erase_owner` removing exactly one owner, idempotently, and refusing an open
  one;
- reopening a persistent state store after it is dropped.

The Host SDK's definition corpus covers a `temporary` state store and the
location DrasiLib fills (`components/host-sdk/tests/definition_corpus`).

## Documentation

`README.md` says where the data lives and what survives which failure;
`CONFIGURATION.md` lists every field with its default and an example
`stateStores` entry.
