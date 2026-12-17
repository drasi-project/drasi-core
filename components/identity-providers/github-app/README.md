# GitHub App identity provider

`drasi-identity-provider-github-app` registers the identity provider kind
`drasi.identity-provider/github-app` (implementation `"1"`, configuration
version `1`). It issues a GitHub App's installation tokens to the components
bound to it, such as the GitHub source and Agent
Activator's GitHub reaction. A component never holds the App's private key.

## Issuer

GitHub's REST API at `apiUrl`: github.com, or GitHub Enterprise Server. The
provider signs a JSON Web Token with the App's private key (RS256, valid for
nine minutes) and, with it, finds the App's installation for a repository
(`GET /repos/{owner}/{repo}/installation`) or an owner
(`GET /orgs/{owner}/installation`, then `GET /users/{owner}/installation`)
and creates installation tokens
(`POST /app/installations/{id}/access_tokens`). `open` checks once that
GitHub accepts the JWT (`GET /app`) and, with `installationId`, that the App
has that installation (`GET /app/installations/{id}`), whose account it
keeps. Each call must answer within 6 seconds, and a request's token within
25 seconds, so a slow GitHub fails as `unavailable` with the provider's own
message before the Host's 30-second deadline.

## Destinations

A request names what it needs in its properties; the provider refuses one it
does not serve with `denied`, before asking GitHub anything:

- **Host.** A `hostname` property, which the Host sends at activation, must
  be `apiUrl`'s host (compared without case). A request without one is not
  refused for it.
- **Repositories.** A `resource` of `owner/name` must be listed in
  `repositories`, by name or as `owner/*`.
- **Owners.** A `resource` that is an owner is served when any
  `repositories` entry has that owner.
- **The App.** `scope: app` gets the App's own JWT, only with `appJwt: true`.
  Any other `scope` is denied.
- **One installation.** With `installationId`, every token is that
  installation's, and a resource whose owner is not the installation's
  account is denied.

An empty `repositories` serves every repository and owner the App is
installed on. A request without `resource` is `invalid`, unless
`installationId` is set: it then gets a token of the whole installation.
`port` and any other property are ignored.

## Credentials

Every answer is `Credentials::Token` for the user `x-access-token`, as Git
expects for installation tokens. `expires_at_ms` is the expiry GitHub gives
an installation token (it lives an hour), or the JWT's (nine minutes). Each
token reaches only what its request names:

| Request | The token reaches |
|---|---|
| `resource: owner/name` | that repository only |
| `resource: owner` | the owner's repositories `repositories` lists, or every repository of the installation when it lists `owner/*` or is empty |
| no `resource`, with `installationId` | every repository of the installation |
| `scope: app` | the App itself, everywhere it is installed (the JWT) |

A component that follows links between repositories asks for the owner's
token: the GitHub source reads the issues a pull request closes and an
issue's parent with it. List every repository of an owner it must follow
links between (or `owner/*`), or a link to an unlisted repository is not
seen. GitHub refuses an owner's token (422, `invalid`) when any repository
listed for that owner is not in the installation.

## Caching

In memory only, and dropped when the provider closes:

- each requested repository's and owner's installation ID, found once;
- each token, by installation and by the repositories it reaches (in
  practice, by the requested resource), until five minutes before it
  expires. A token GitHub issues without an expiry is not kept. When GitHub
  no longer knows a cached installation while renewing a token (404: the App
  was reinstalled), the installation is found again, once;
- the configured installation's account.

The Host caches nothing. A token GitHub revokes before it expires is
returned until it is renewed.

## Errors and logs

| Reason | When |
|---|---|
| `unavailable` (retryable) | GitHub cannot be reached, takes too long, answers 5xx or 429, limits the rate, or its answer is cut off |
| `notFound` | The App has no installation for the resource; at `open`, no installation with `installationId` |
| `denied` | A destination above; GitHub refuses the JWT (401: a wrong `appId` or key) or the request (403 and other refusals) |
| `invalid` | A request without `resource` or with a malformed one; GitHub answers 400 or 422; GitHub's answer is unusable (no token, no installation ID, too large, not JSON) |

A message names GitHub, the request's property or the HTTP status, never a
value of the request or the configuration, and never GitHub's own text.
`open` fails with these reasons when GitHub refuses the App. The provider
logs only a warning when GitHub cannot be reached at `open`, naming its kind
and resource; the Host logs each failure.

## Departures from the standard

These departures are unresolved review items, not approved exceptions.
The standard remains unchanged.

- **A second Drasi dependency.** The crate depends on `drasi-github-common`
  besides `drasi-plugin-sdk`: the App authentication and the REST transport
  (the pinned API version, failure classification, the TLS client) are
  shared with the GitHub source and Agent Activator's GitHub reaction, and a
  copy would duplicate security-sensitive code.
- **`open` when GitHub cannot be reached.** It logs a warning and succeeds;
  requests then fail `unavailable` until GitHub answers, and components
  retry them. Failing `open` instead would leave the components bound to the
  provider waiting: DrasiLib does not construct an identity resource again
  after a failed `open`, even a retryable one, until the definition is
  applied again or the instance restarts.

Every setting, with an example definition, is in
[CONFIGURATION.md](CONFIGURATION.md). The
[identity provider standard](../STANDARD.md) remains authoritative.
