# Garnet state store

`drasi-state-store-garnet` keeps the state of the components bound to a
`drasi.state-store/garnet` store in a Garnet or Redis server: the element,
result, archive and future indexes of queries and stateful continuous models,
their checkpoints, outbox and live result rows, and the key-value state the
Host serves from the store. A host links it with `provider::plugin()`; it is
not a loadable library. Its fields and an example are in
[CONFIGURATION.md](CONFIGURATION.md).

## Where the data lives

Everything is in the database the `connectionString` URL names. Each component
of each graph owns one partition: every key of it is
`<index>:{<partition>}…`, where the hash tag is the component's storage key in
its graph scope (`StorageScope::component_key` of the `computation` namespace
and the graph ID), so one component's keys share a Redis Cluster slot. The key
`drasi:storage-identity-format` records the key format; a database whose keys
use another format is refused when a component's indexes are created.

A commit sends a component's staged writes as one `MULTI`/`EXEC`. Each
operation of a component's bundle runs in the bundle's cleanup scope
(`drasi_core::graph::BlockingScope`), so a command whose caller stopped
waiting stays owned until the server has answered it; stopping the component
awaits those commands and discards any uncommitted session.

## What survives which failure

The store cannot see how the server keeps its data. It declares the guarantee
its configuration states:

| `durability` | Committed data survives | The store provides |
|---|---|---|
| absent | nothing the store can promise | `indexedState`, `keyValueState` |
| `processRestart` | a restart of the Drasi process, as the server's persistence (RDB or AOF) and eviction policy guarantee | `indexedState`, `keyValueState`, `persistence` |

Set `processRestart` only when the server keeps the data without evicting it.
Whether the data also survives a restart or loss of the server itself is the
server's configuration; the store makes no claim about it. A component that
requires `persistence` refuses a store without it.

## Pruning and erasure

The store lists and erases its owners for DrasiLib's orphan pruning:

- `inventory` scans the database (`SCAN`, so its cost grows with the whole
  keyspace) and lists every partition of the `computation` namespace by graph
  and component. A partition of another namespace is another provider's and
  is not listed; a Drasi key whose hash tag is not a component key (for
  example one written through `GarnetStateStore`, which uses a bare component
  ID) is reported unmapped and never pruned. Keys of other applications are
  ignored.
- `erase_owner` deletes every key of one partition. It is idempotent, and it
  refuses a partition that a bundle of this process holds open. It cannot see
  a bundle of another process, so a server shared by several Drasi processes
  relies on DrasiLib erasing only owners its own records say it created.

## Credentials

A password in the connection URL is a credential. Supply the whole URL as a
secret reference (`${secret:…}`) so that the definition never holds it.
Secrets never enter a configuration's fingerprints, so a change of server made
only inside the secret is not seen as a change of the store's state.

## Validation

```sh
cargo test --locked -p drasi-state-store-garnet
cargo test --locked -p drasi-state-store-garnet --tests -- --ignored   # needs a container runtime
```

The ignored tests start a Redis container through `testcontainers`.
