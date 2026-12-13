# Test identity provider

`drasi-identity-test-fixture` publishes the hermetic identity
provider `drasi.test/identity` (implementation `"1"`, configuration version
`1`) for tests of identity binding, activation credentials and on-demand
credentials. It loads statically (`PluginLibrary::from_definition(plugin()?)`)
or dynamically (build with `--features dynamic-plugin`). It is not published.

| Field | Type | Default | Description |
|---|---|---|---|
| `credentials` | string | `usernamePassword` | `usernamePassword` (password `test-pass`), `token` (token `test-token`) or `certificate` (fixed test PEMs) |
| `username` | string | `test-user` | Username of the returned credentials |
| `failWith` | string | none | Fail every request with `notFound`, `denied`, `invalid` or `unavailable` |
| `echoProperties` | boolean | `false` | Return `{"properties": ..., "call": n}` as the password or token |

Every provider provides `identity`; it keeps no data, so a change of any
setting builds it again (`runtime`).

The exported `drasi_test_identity_get_credentials_calls` and
`drasi_test_identity_reset` functions count requests across all providers of
the library.
