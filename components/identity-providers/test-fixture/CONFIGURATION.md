# Test identity provider: configuration

`drasi-identity-provider-test-fixture` is a hermetic identity provider for tests of
identity binding, activation credentials and on-demand credentials. It
returns fixed credentials, or a fixed failure, and counts its requests. It is
not published. What it is for is in the [README](README.md).

## Kinds

| Kind | Implementation | Configuration version | Role |
|---|---|---|---|
| `drasi.identity-provider/test` | `1` | `1` | identity provider |

## Fields

One flat object; unknown keys are refused and every field is optional. The
provider keeps no data, so every field is marked `runtime`: a change builds
the provider again
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)).

| Field | Type | Default | Meaning |
|---|---|---|---|
| `credentials` | `usernamePassword`, `token` or `certificate` | `usernamePassword` | Credentials returned: password `test-pass`, token `test-token`, or a fixed test certificate and key |
| `username` | string | `test-user` | Username of the returned credentials |
| `failWith` | `notFound`, `denied`, `invalid` or `unavailable` | none | Fail every request with this reason instead |
| `echoProperties` | boolean | `false` | Return `{"properties": …, "call": n}` as the password or token, so a test can observe the request's context and refreshes |

The library also exports `drasi_test_identity_get_credentials_calls` and
`drasi_test_identity_reset`, which count requests across every provider it
created.

## Example

```yaml
identityProviders:
  db-login:
    kind: drasi.identity-provider/test
    config: {credentials: token, echoProperties: true}
    context: {tenant: shop}
```

A component that takes credentials names it with `identity: db-login`, or
every such component does through `defaults: {identity: db-login}`.

## Capabilities

| Kind | Provides | Requires | Most concurrent requests |
|---|---|---|---|
| `drasi.identity-provider/test` | `identity` | none | 16 |

See [providers](../../../docs/reference/capabilities.md#providers) for how
a component's `identity` binds to it.
