# File secret store: configuration

`drasi-secret-store-file` resolves secret references from one JSON file whose
top-level object maps secret names to string values. Values are read per
request: the file is read when the secret store opens and again at every
request, and no value is kept between requests. What it is is in the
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

The same failures apply when the secret store opens, which fails its
construction, and at every request, which fails the build of the component
that holds the reference:

| Failure | Reason |
|---|---|
| The file is missing or cannot be read | `unavailable` (retryable) |
| A read has not finished after 10 seconds | `unavailable` (retryable) |
| The file is over 4 MiB, or is not a JSON object of strings | `invalid` |
| A name is not in the file | `notFound` |

Messages name the file and never contain its content or a secret value.
A value changed in the file takes effect at the next request, so the next
time a component that references it is built; there is no rebuild of the
secret store. Replace the file atomically (write a new file and rename it),
so that no request reads it half-written. A change of `path` builds the
secret store again.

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
