# Redb configuration store: configuration

`drasi-config-store-redb` is a transactional, encrypted configuration store
for managed DrasiLib instances. It keeps each instance's accepted
configuration, the IDs DrasiLib allocated, and the journal of configuration
changes in one [redb](https://docs.rs/redb) file, so they survive a restart.
One store serves several instance IDs. It is a Rust library, not a plugin: a
program passes it to `DrasiLibBuilder::with_configuration_store`
([configuration store settings](../../../docs/reference/settings.md#configuration-store)).

## Kinds

The store has no factory kind and is not named in a graph definition. Its
type is `drasi_config_store_redb::RedbConfigurationStore`.

## Fields

| Setting | Type | Default | Meaning |
|---|---|---|---|
| `path` | path | required | The database file, opened or created |
| `key` | `[u8; 32]` | required | Encryption key of definitions, journal entries, receipts, snapshots and metadata. Keep it outside the database, for example in a secret store |
| `options.receipt_batch_capacity` | `Option<NonZeroUsize>` | `None` (keep every receipt) | Request IDs per receipt batch. A full batch expires when a new request ID is generated. Once set it is kept in the database and cannot be disabled or changed |

`RedbConfigurationStore::new(path, key)` uses the default options;
`new_with_options(path, key, ConfigurationStoreOptions { … })` takes them.
Opening fails for a file in a format the release does not read, or a key that
does not open it. `rotate_key(key)` re-encrypts everything atomically while no
session is open. Commits use immediate durability.

## Example

```rust,ignore
use drasi_config_store_redb::RedbConfigurationStore;
use drasi_lib::DrasiLib;
use std::sync::Arc;

let key: [u8; 32] = read_key_from_secret_store()?;
let store = Arc::new(RedbConfigurationStore::new("state/configuration.redb", key)?);
let core = DrasiLib::builder()
    .with_id("stockroom")
    .with_configuration_store(store)
    .build()
    .await?;
```

## Capabilities

| Store | Provides | Effect |
|---|---|---|
| `RedbConfigurationStore` | `configurationPersistence`, and so `stableComponentIds` | Configuration, allocated IDs and change history survive a restart. Every component must be reconstructible from its stored configuration, so `build` refuses builder components and preconstructed objects |

See [Managed configuration](../../../docs/reference/managed-configuration.md).
