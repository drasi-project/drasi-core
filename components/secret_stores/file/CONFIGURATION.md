# File secret store: configuration

`drasi-secret-store-file` resolves secret references from one JSON file whose
top-level object maps secret names to string values. The file is read once,
when the secret store opens, and kept in memory. What it is is in the
[README](README.md).

## Kinds

| Kind | Implementation | Configuration version | Role |
|---|---|---|---|
| `drasi.secret-store/file` | `1` | `1` | secret store |

## Fields

One flat object; unknown keys are refused.

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `path` | string | required | runtime | The secrets file. Nonempty. A change builds the secret store again ([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)) |

A secret store's own configuration cannot read a secret; it may use
environment references (`${env:SECRETS_FILE}`).

| Failure | Reason |
|---|---|
| The file cannot be read | `unavailable` (retryable) |
| The file is not a JSON object of strings | `invalid` |
| A name is not in the file | `notFound` |

Messages name the file and never contain its content or a secret value.
Changes to the file take effect when the secret store is built again: at the
next start of its graph, or when its `secretStores` entry changes.

## Example

```yaml
secretStores:
  vault: {kind: drasi.secret-store/file, config: {path: ./secrets.json}}
sources:
  orders: {kind: drasi.source/sqlite-changes, config: {path: data/shop.db, tables: [orders]}}
reactions:
  notify:
    kind: drasi.reaction/http
    inputs: [orders]
    config:
      baseUrl: https://hooks.example.com
      token: "${secret:HOOK_TOKEN}"
```

`secrets.json`:

```json
{"HOOK_TOKEN": "s3cr3t-token-value"}
```

## Capabilities

| Kind | Provides | Requires | Most concurrent requests |
|---|---|---|---|
| `drasi.secret-store/file` | `secrets` | none | 16 |
