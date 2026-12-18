# `drasi.source/github` configuration

How the source works is in [DESIGN.md](DESIGN.md); the graph it writes is in
[DOMAIN-MODEL.md](DOMAIN-MODEL.md).

## Example

```yaml
stateStores:
  main: {kind: drasi.state-store/rocksdb, config: {path: indexes}}
secretStores:
  vault: {kind: drasi.secret-store/file, config: {path: /run/secrets/drasi.json}}
sources:
  github:
    kind: drasi.source/github
    stateStore: main                       # the subscribers' progress must persist
    config:
      path: data/github.redb
      repositories: [acme/widgets, acme-tools/*]
      token: ${secret:vault/github-token}
      webhookSecret: ${secret:vault/github-webhook-secret}
      host: 0.0.0.0
      tlsCertificatePem: ${secret:vault/tls-cert}
      tlsPrivateKeyPem: ${secret:vault/tls-key}
      deliveryLogs: [{repository: acme/widgets, hookId: 1}]
```

This example uses a fixed token, without the separate identity and paired
bootstrap plugins. For GitHub App authentication, register
`drasi.identity-provider/github-app`, bind it with `identity`, and omit
`token`. Reading the App's delivery log (`{app: true}`) needs the App's JWT:
set `appJwt: true` on that provider. A registered
`drasi.bootstrap-provider/github-coordinated` can be bound to the source's
`bootstrap` input for subscribers' coordinated starting state.

## Fields

Keys are camelCase; unknown keys are refused. **Change** says what changing
the field means: `state` rebuilds what the subscribers hold from this source,
and `runtime` restarts the source. A secret changes no fingerprint; it is
resolved again whenever the source starts.

| Field | Type | Default | Change | Description |
|---|---|---|---|---|
| `stream` | string, required | from the graph | derived (no fingerprint) | The output stream every change carries. DrasiLib fills it; a graph definition leaves it out. |
| `path` | string, required | | state | The redb file holding what the source knows of GitHub, its journal, and the deliveries it handled. Its directory must exist; the source creates the file. |
| `repositories` | array, required, at least one | | state | The repositories served: `owner/name`, or `owner/*` for every repository of an owner. Deliveries for others are acknowledged and ignored. |
| `apiUrl` | string | `https://api.github.com/` | state | The REST API's base URL; `https://<host>/api/v3/` for GitHub Enterprise Server. |
| `webhookSecret` | string, required, **secret** | | runtime | The webhook's secret: each delivery's `X-Hub-Signature-256` must be its HMAC. |
| `webhookSecretSecondary` | string, **secret** | none | runtime | A second accepted secret, for rotation without downtime. |
| `token` | string, **secret** | none | runtime | A fixed REST token, such as a fine-grained personal access token, for development. Without it, the identity provider bound to the source issues tokens; one of the two is required, and a definition with neither is refused at `token`. |
| `host` | string (IP address) | `127.0.0.1` | runtime | The listener's address. |
| `port` | integer, 0–65535 | `9100` | runtime | The listener's port; `0` picks a free one. |
| `webhookPath` | string | `/webhook` | runtime | The route GitHub delivers to; not `/health`. |
| `maxPayloadBytes` | integer, 1–26214400 | `26214400` | runtime | The largest delivery accepted; larger ones get 413. GitHub caps payloads at 25 MiB. |
| `requestTimeoutMs` | integer ≥ 1 | `10000` | runtime | The deadline for reading and admitting one delivery. GitHub gives up after 10 s. |
| `headerReadTimeoutMs` | integer ≥ 1 | `10000` | runtime | The deadline for a client to send its headers. |
| `maxConnections` | integer, 1–65536 | `256` | runtime | Connections open at once; more are closed. |
| `tlsCertificatePem` | string | none | runtime | Serve TLS with this PEM certificate chain; requires `tlsPrivateKeyPem`. |
| `tlsPrivateKeyPem` | string, **secret** | none | runtime | The PEM key of `tlsCertificatePem`. |
| `deliveryLogs` | array | `[]` | runtime | Delivery logs to recover failed deliveries from. Each entry is `{app: true}` (the App's webhook), `{repository: owner/name, hookId}` or `{organization, hookId}`. |
| `deliveryCheckIntervalMs` | integer ≥ 1 | `300000` | runtime | How often the delivery logs are read. |
| `eventRetentionMs` | integer ≥ 1 | `86400000` (1 day) | runtime | How long event nodes stay after the source admitted them. |
| `closedRetentionMs` | integer ≥ 1 | `604800000` (7 days) | runtime | How long closed issues and pull requests stay after they were first seen closed. Completed workflow runs, and comments on objects the source does not hold, stay this long after their last change. |
| `deliveryRetentionMs` | integer ≥ 1 | `604800000` | runtime | How long handled delivery IDs are remembered, so a redelivery changes nothing. |
| `retentionCheckIntervalMs` | integer ≥ 1 | `60000` | runtime | How often retention runs. |
| `readOnStart` | boolean | `true` | runtime | Read every served repository's open issues and pull requests at each start, so changes missed while stopped are seen. |
| `readComments` | boolean | `true` | runtime | When reading every repository, read the comments and review comments of its open issues and pull requests: one request per 100 comments of each one that has any. Turn off for very large repositories; comments then arrive only with deliveries. |
| `readConcurrency` | integer, 1–64 | `4` | runtime | Objects read from GitHub at once. |
| `maxPages` | integer ≥ 1 | `100` | runtime | The most pages of 100 items one list follows; a longer list fails (a delivery log past it causes a whole read). |
| `apiTimeoutMs` | integer ≥ 1 | `30000` | runtime | The deadline of one REST request. |
| `snapshotReadTimeoutMs` | integer ≥ 1 | `300000` | runtime | How long a new subscriber's snapshot waits for the running source to read GitHub; after it, the snapshot holds what the source last read. |
| `maxJournalBytes` | integer ≥ 1048576 | `268435456` (256 MiB) | runtime | The largest journal. While a subscriber holds the history and the journal is full, deliveries answer 500 (and are recovered later). |
| `stoppedHistoryLimitBytes` | integer ≥ 0 | `maxJournalBytes` | runtime | While every subscriber is stopped, the journal keeps at most this many bytes and releases the oldest records beyond it. |

## GitHub setup

1. **Authentication.** Create a GitHub App and install it on the repositories,
   then configure `drasi.identity-provider/github-app`
   and bind it with `identity`. The App needs read access to *Issues*,
   *Pull requests*, *Checks*, *Actions*, *Commit statuses*, *Contents*
   (releases and their tags) and *Metadata*; reading the App's delivery log
   needs `appJwt: true`. For development, a fine-grained personal access
   token with the same read permissions can go in `token` instead. The
   source also queries GitHub's GraphQL API, beside `apiUrl`, with the same
   credentials.
2. **Webhook.** Use the App's webhook, or a repository or organization
   webhook. Set the payload URL to `https://<host>/webhook`, the content type
   to `application/json`, and the secret to `webhookSecret`. Subscribe to
   *Issues*, *Issue comments*, *Pull requests*, *Pull request reviews*,
   *Pull request review comments*, *Workflow runs*, *Releases*,
   *Sub issues*, *Milestones*, *Repositories*, *Pushes*, *Check runs*,
   *Check suites* and *Statuses*. Without one of them, what it would update
   is as current as the last whole read.
   One listener serves every repository, owner and installation in
   `repositories`.
3. **Recovery.** List the webhook in `deliveryLogs`, with its `hookId` for a
   repository or organization webhook.

## Webhook requests

`POST {webhookPath}` takes GitHub's request: a JSON body, `X-Hub-Signature-256`,
`X-GitHub-Event` and `X-GitHub-Delivery`.

| Answer | When |
|---|---|
| 202 `{"admitted": true}` | The delivery is committed to the journal. |
| 202 `{"ignored": true}` | It is about a repository the source does not serve, or none. |
| 200 `{"duplicate": true}` | Its delivery ID was handled before. |
| 200 `{"pong": true}` | `ping`. |
| 400 | A header is missing or malformed, or the body is not JSON. |
| 401 | The signature does not match. |
| 408 | The body did not arrive within `requestTimeoutMs`. |
| 413 | The body exceeds `maxPayloadBytes`. |
| 500 | The delivery could not be committed (GitHub records the failure; the delivery log recovers it). |
| 503, `Retry-After` | The source is paused or stopping. |

`GET /health` answers `{"status": "healthy"}` or `"paused"`.

## Updates, removal and erase

The source has no in-place updates: a `runtime` change restarts it, and a
`state` change rebuilds what its subscribers hold. Removing the source with
erase deletes `path`, if this source created it. Removing it without erase
keeps the file. The same instance, graph and source ID resume from it;
a different owner refuses it and cannot erase it. Activation generations
do not change journal ownership.

## Operations

- **Expose the listener.** Keep the default loopback address behind a reverse
  proxy, or bind `0.0.0.0` with TLS.
- **Rotate the webhook secret.** Set the new secret as
  `webhookSecretSecondary`, change it on GitHub, then make it `webhookSecret`
  and remove the secondary.
- **Missed deliveries.** Configure `deliveryLogs`. After an outage longer than
  GitHub's log keeps (about three days), restart the source with
  `readOnStart: true`.
- **Journal size.** Watch for `journal is full` warnings: a subscriber is
  behind. Raise `maxJournalBytes`, or find the stalled subscriber.

## Troubleshooting

| Symptom | Cause |
|---|---|
| GitHub shows 401 for deliveries | `webhookSecret` differs from the webhook's secret. |
| Deliveries are 202 `ignored` | The repository is not in `repositories`. |
| Nodes never appear after a delivery | Reads fail: look for `reading … was refused` (permissions, or the App isn't installed) or `will retry` (GitHub unreachable or rate-limited). |
| A pull request's `checks` stays `none` | The App lacks *Checks* or *Commit statuses* read access, or the webhook does not send check events. |
| Start fails with `belongs to source` | `path` was created by another source; use another file. |
