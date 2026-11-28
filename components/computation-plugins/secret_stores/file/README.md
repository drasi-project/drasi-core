# Native file secret store

`drasi-computation-secret-store-file` publishes the secret-store provider
`drasi.file/secret-store` (implementation `"1"`, configuration version `1`). It
loads statically (`NativePlugin::from_definition(plugin()?)`) or dynamically
(build with `--features dynamic-plugin`).

Configuration:

| Field | Type | Required | Description |
|---|---|---|---|
| `path` | string | yes | JSON file whose top-level object maps secret names to string values |

The file is read once, when the store opens, and kept in memory; changes need
a new provider (recreate the resource or host instance). A missing name fails
`notFound`; an unreadable file fails `unavailable` (retryable) and an invalid
file fails `invalid`. Errors never contain secret values or file content.

Like every secret store, its own configuration may reference only the
environment (`env:NAME`, `env-json:NAME`), for example
`{"path": {"Reference": {"resource": "environment", "key": "env:SECRETS_FILE", "secret": false}}}`
for a host instance.

This ports the legacy `drasi-secret-store-file` plugin
(`components/legacy/secret_stores/file`).
