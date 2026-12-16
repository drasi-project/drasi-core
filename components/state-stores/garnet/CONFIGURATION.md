# Garnet state store: configuration

`drasi-state-store-garnet` keeps a store's element, result, archive and output
indexes in a Garnet or Redis server. Its `drasi.state-store/garnet` provider is
static only: a host registers `provider::plugin()`; it is not a loadable
library. Where the data lives and what survives which failure are in the
[README](README.md).

## Kinds

| Kind | Implementation | Configuration version | Role |
|---|---|---|---|
| `drasi.state-store/garnet` | `1` | `1` | state store |

## Fields

One flat object; unknown keys are refused. The **Change** column gives each
field's change mark
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)).

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `connectionString` | string | required | state | `redis://` or `rediss://` URL, such as `redis://host:6379`. It may hold a password: supply it as a secret reference |
| `durability` | `processRestart` | none | runtime | Set it when the server's persistence and eviction configuration keeps committed data across a Drasi restart. The store then provides `persistence`; without it the store provides only `indexedState` and `keyValueState`, and components that require persistence refuse it |
| `enableArchive` | boolean | `false` | state | Keep the archive index that point-in-time (past-value) query functions read |

## Example

```yaml
secretStores:
  vault: {kind: drasi.secret-store/file, config: {path: ./secrets.json}}
stateStores:
  shared:
    kind: drasi.state-store/garnet
    config:
      connectionString: "${secret:GARNET_URL}"
      durability: processRestart
```

## Capabilities

| Kind | Provides | May provide | May require |
|---|---|---|---|
| `drasi.state-store/garnet` | `indexedState`, `keyValueState`; `persistence` with `durability: processRestart` | `persistence` | `stableComponentIds` |

A Garnet store has no location setting, so it cannot be `temporary`. See
[resource kinds](../../../docs/reference/capabilities.md#resource-kinds).
