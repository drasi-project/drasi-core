# `drasi.identity-provider/github-app` configuration

What the provider does is in the [README](README.md).

## Kinds

| Kind | Implementation | Configuration version | Role |
|---|---|---|---|
| `drasi.identity-provider/github-app` | `1` | `1` | identity provider |

## Example

An entry under a definition's `identityProviders`, and a component that names
it with `identity` (or every component that takes credentials, through
`defaults: {identity: github}`):

```yaml
secretStores:
  vault: {kind: drasi.secret-store/file, config: {path: /run/secrets/drasi.json}}
identityProviders:
  github:
    kind: drasi.identity-provider/github-app
    config:
      appId: "123456"
      privateKey: ${secret:vault/github-app-key}
      repositories: [acme/widgets, acme/gadgets, acme-tools/*]
      appJwt: true                  # allow App-scoped credential requests
defaults: {identity: github}
```

An individual component can instead name this entry with `identity: github`.
The provider declaration does not require the GitHub source or another
particular component to be registered.

## Fields

One flat object; keys are camelCase and unknown keys are refused. Every
field's change class is `runtime`: the provider keeps only caches, so a
change builds it again while the components bound to it keep their state
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)).

| Field | Type | Default | Secret | Change | Description |
|---|---|---|---|---|---|
| `appId` | string, required | | no | runtime | The App's ID, written as a string (`"123456"`), or its client ID. |
| `privateKey` | string, required | | **yes** | runtime | The App's RSA private key, PEM: PKCS#1 as GitHub generates it, or PKCS#8, of 2048 to 8192 bits. A definition gives it as `${secret:…}` or `${env:…}`; it is checked when the provider is built. |
| `apiUrl` | string | `https://api.github.com/` | no | runtime | The REST API's base URL; `https://<host>/api/v3/` for GitHub Enterprise Server. A request's `hostname` must be its host. |
| `installationId` | integer ≥ 1 | none | no | runtime | Issue tokens of this installation only, instead of finding the installation of each requested repository or owner. `open` checks that the App has it; a request for another account's repository or owner is denied. |
| `repositories` | array of strings | `[]` | no | runtime | The repositories a request may name: `owner/name`, or `owner/*` for every repository of an owner. An owner may be requested when an entry has that owner; its token reaches the owner's entries (every repository of the installation with `owner/*`). When nonempty, every installation-token request must name a resource, even with `installationId`. Empty allows every repository and owner the App is installed on. |
| `appJwt` | boolean | `false` | no | runtime | Answer `scope: app` requests with the App's own JWT (valid for nine minutes). The JWT can act as the App wherever it is installed, so allow it only where it is needed: reading the App's webhook delivery log. |

A refusal names its field and never quotes the value.

## Requests

A component asks for credentials with these properties; others are ignored:

| Property | Meaning |
|---|---|
| `resource` | `owner/name` for a token of that repository, or `owner` for a token of the owner's repositories. Required unless `scope` is `app`, or `installationId` is set and `repositories` is empty; only the latter case gives a token of the whole installation without a resource. |
| `scope` | `app` for the App's JWT; refused unless `appJwt` is `true`. Any other value is denied. |
| `hostname` | When present, must be `apiUrl`'s host; any other is denied. The Host sends it at activation. |

The Host's activation request carries only `hostname` and `port`. When a
resource is required, pin it in this identity provider entry's `context`,
for example `context: {resource: acme/widgets}`.

The answer is a token credential for the user `x-access-token`, with its
expiry. Failures are classified: GitHub unreachable, too slow (6 seconds a
call, 25 a request), a 5xx, 429 or a rate limit is `unavailable` (retry
later); no installation is `notFound`; a malformed request, a 400 or 422, or
an unusable answer from GitHub is `invalid`; a destination outside the
settings, or a refusal by GitHub, is `denied`.

## Capabilities

| Kind | Provides | Requires | Most concurrent requests |
|---|---|---|---|
| `drasi.identity-provider/github-app` | `identity` | none | 16 |

## GitHub App setup

Create the App (organization settings → Developer settings → GitHub Apps),
generate a private key, and install the App on the repositories it serves.
Grant the permissions and webhook subscriptions documented by each bound
component. A token reaches what its request
names and never more than the App was granted.

## Troubleshooting

- **The provider fails to open with `denied`.** GitHub rejected the JWT:
  check `appId` and that `privateKey` is the App's current key.
- **The provider fails to open with `notFound`.** The App has no
  installation with `installationId`.
- **The provider fails to open with `unavailable`.** Restore GitHub
  connectivity, then rebuild the DrasiLib instance to retry resource
  construction.
- **The provider fails to open with `invalid`.** GitHub returned unusable
  installation metadata, such as a missing account login.
- **`invalid` for a missing resource.** Name a repository or owner. Omitting
  it is allowed only for `scope: app`, or with `installationId` and empty
  `repositories`.
- **`notFound` for a repository.** The App is not installed there, or the
  installation does not include the repository.
- **`denied` for a repository or owner.** It is outside `repositories`, or
  not of the account of `installationId`.
- **`invalid` for a repository with `installationId`.** GitHub refused the
  token (422): the installation does not include the repository.
- **`invalid` for an owner.** GitHub refused the owner's token (422): a
  repository `repositories` lists for that owner is not in the App's
  installation. GitHub refuses the whole request, so list only installed
  repositories, or use `owner/*`.
- **A link between two repositories is not found.** The owner's token
  reaches only the owner's repositories in `repositories`: list both, or
  `owner/*`.
