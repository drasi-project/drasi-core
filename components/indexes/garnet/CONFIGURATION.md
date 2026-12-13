# Garnet index provider: configuration

`drasi-index-garnet` keeps a store's element, result, archive and output
indexes in a Garnet or Redis server. Its `drasi.garnet/indexes` provider is
static only: a host registers `provider::plugin()`; it is not a loadable
library.

## Kinds

| Kind | Implementation | Configuration version | Category |
|---|---|---|---|
| `drasi.garnet/indexes` | `1` | `1` | index provider |

## Fields

One flat object; unknown keys are refused. The **Change** column gives each
field's change mark
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)).

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `connectionString` | string | required | state | `redis://` or `rediss://` URL, such as `redis://host:6379`. It may hold a password: supply it as a secret reference |
| `durability` | `processRestart` | none | runtime | Set it when the server's persistence and eviction configuration keeps committed data across a Drasi restart. The store then provides `persistence`; without it the store provides none and components that require persistence refuse it |
| `enableArchive` | boolean | `false` | state | Keep the archive index that point-in-time (past-value) query functions read |

## Example

```yaml
secretStores:
  vault: {kind: drasi.file/secret-store, config: {path: ./secrets.json}}
storage:
  shared:
    kind: drasi.garnet/indexes
    config:
      connectionString: "${secret:GARNET_URL}"
      durability: processRestart
```

## Capabilities

| Kind | Provides | May provide | May require | Most concurrent requests |
|---|---|---|---|---|
| `drasi.garnet/indexes` | `persistence` with `durability: processRestart` | `persistence` | `stableComponentIds` | 16 |

See [providers](../../../docs/reference/capabilities.md#providers).
