# HTTP bootstrap provider: configuration

`drasi-bootstrap-provider-http` supplies the starting state of an HTTP or gRPC
source's subscribers by reading a REST API's pages and mapping each item to a
node or relation with templates. It takes the served source and stream from
the graph, never from configuration. What the provider does is in the
[README](README.md); the checklist it meets is the
[bootstrap provider standard](../STANDARD.md).

## Kinds

| Kind | Implementation | Configuration version | Serves |
|---|---|---|---|
| `drasi.bootstrap-provider/http` | `1` | `1` | The source whose `bootstrap` names it, or the single source a query reads when the provider is the query's own |

## Fields

One object. Keys are camelCase at every level and an unknown key at any level
is refused when the graph asks for the provider's description, before any
I/O; a refusal names the setting (`settings.endpoints[0].url`). `settings`
is required; every other field has the default shown.

The **Change** column says what changing the field means: `state` (the
starting state no longer applies), `runtime` (the provider is built again)
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)).

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `settings` | object | required | see below | The endpoints to read and the request policy |
| `nodeLabels` | array of strings | `[]` (every mapped label) | state | Upper bound on the node labels read. Each query's labels narrow it |
| `relationLabels` | array of strings | `[]` (every mapped label) | state | Upper bound on the relation labels read |
| `outputCapacity` | integer | `64` | runtime | Elements buffered between the reader and the query, `1..=65536` |
| `maxResponseBytes` | integer | `16777216` (16 MiB) | runtime | Largest response body accepted, `1..=33554432` |
| `maxDurationMs` | integer | `300000` | runtime | Deadline for the whole snapshot, at least 1 |
| `shutdownTimeoutMs` | integer | `5000` | runtime | Bound on waiting for the reader to stop, at least 1 |
| `maxRedirects` | integer | `0` | runtime | Redirects followed within the endpoint's origin (scheme, host and port), `0..=10`. With `0` a redirect status fails the request |
| `httpVersion` | `http1`, `http2` or `auto` | `http1` | runtime | `http2` is HTTP/2 only (ALPN over TLS, prior knowledge over `http://`); `auto` uses HTTP/2 when the server offers it through ALPN |
| `tlsCaPem` | string | none | runtime | PEM CA certificates trusted in addition to the bundled Mozilla roots, at most 256 KiB |
| `tlsClientCertificatePem` | string | none | runtime | PEM client certificate chain for mutual TLS, at most 256 KiB. Requires `tlsClientPrivateKeyPem` |
| `tlsClientPrivateKeyPem` | secret string | none | runtime | PEM private key (PKCS#8, PKCS#1 or SEC1) of the client certificate |

### `settings`

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `endpoints` | array of endpoints | required | state | The endpoints read, in order |
| `timeoutMs` | integer | `30000` | runtime | Deadline of one request, OAuth2 token requests included, at least 1 |
| `maxRetries` | integer | `3` | runtime | Retries of a failed request, `0..=100` |
| `retryDelayMs` | integer | `1000` | runtime | Ceiling of the first retry delay. It doubles per retry, with jitter, up to 60 s; a 429 or 503 response's `Retry-After` raises it |
| `maxPages` | integer | `10000` | runtime | Pages read from one endpoint at most, at least 1. A snapshot that needs more fails |

### Endpoint

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `url` | string | required | state | `http://` or `https://` URL, without credentials or a fragment |
| `method` | `GET`, `POST` or `PUT` | `GET` | state | Request method |
| `headers` | map of strings | none | state | Request headers |
| `body` | any JSON | none | state | Request body for `POST` and `PUT` |
| `auth` | object | none | runtime | Request authentication, below |
| `pagination` | object | none (one request) | state | How further pages are requested, below |
| `response` | object | required | state | How the response is parsed and mapped, below |

`auth.type` selects the scheme. Secret fields are secret positions: in a
definition they take `${secret:NAME}` references.

| `auth.type` | Fields |
|---|---|
| `bearer` | `token` (secret) |
| `apiKey` | `location` (`header` or `query`), `name`, `value` (secret) |
| `basic` | `username`, `password` (secret, optional; empty when absent) |
| `oauth2ClientCredentials` | `tokenUrl`, `clientId`, `clientSecret` (secret), `scopes` (optional) |

`pagination.type` selects the scheme. Followed URLs must stay on the
endpoint's origin.

| `pagination.type` | Fields (default) |
|---|---|
| `offsetLimit` | `pageSize` (required), `offsetParam` (`offset`), `limitParam` (`limit`), `totalPath` (optional JSONPath to the total count) |
| `pageNumber` | `pageSize` (required), `pageParam` (`page`), `pageSizeParam` (`per_page`), `totalPagesPath` (optional) |
| `cursor` | `cursorParam` and `cursorPath` (required), `hasMorePath`, `pageSizeParam`, `pageSize` (optional) |
| `linkHeader` | `pageSizeParam`, `pageSize` (optional); follows the RFC 5988 `Link` header |
| `nextUrl` | `nextUrlPath` (required), `baseUrl` (optional, prefixed to a relative next URL) |

| `response` field | Type | Default | Meaning |
|---|---|---|---|
| `itemsPath` | string | `$` | JSONPath to the array of items |
| `contentType` | `json`, `xml` or `yaml` | from the response's `Content-Type` | Parses the body as this type. A `text/plain` body is a string without it |
| `mappings` | array | required | One entry per element produced from an item |
| `mappings[].elementType` | `node` or `relation` | required | Element kind |
| `mappings[].operation` | `insert`, `update` or `delete` | `update` | Change emitted; `update` inserts an absent element |
| `mappings[].template` | object | required | `id`, `labels` (required), `properties`, and `from`, `to` for a relation; each a template over `item` |

A template with a single path (`{{item.count}}`) keeps the value's JSON type;
any other template's text becomes JSON when it parses as JSON. The template
helpers are those of the HTTP source's webhook mappings.

## Example

```yaml
secretStores:
  vault: {kind: drasi.secret-store/file, config: {path: ./secrets.json}}
sources:
  rooms:
    kind: drasi.source/http
    bootstrap: {provider: rooms-snapshot}
    config: {port: 9000}
bootstrapProviders:
  rooms-snapshot:
    kind: drasi.bootstrap-provider/http
    config:
      nodeLabels: [Room]
      settings:
        endpoints:
          - url: https://api.example.com/rooms
            auth: {type: bearer, token: "${secret:ROOM_API_TOKEN}"}
            pagination: {type: offsetLimit, pageSize: 100}
            response:
              itemsPath: $.items
              mappings:
                - elementType: node
                  template:
                    id: "{{item.id}}"
                    labels: [Room]
                    properties: {value: "{{item.value}}"}
```

## Capabilities

| Kind | Completion | Pairing protocol | Source progress | Namespace | Element identity |
|---|---|---|---|---|---|
| `drasi.bootstrap-provider/http` | quiescent | none | none | served source | none declared |

The provider establishes no replay boundary and reports no watermark: order
its snapshot before live changes, or use an upstream-consistent API. It reads
only the mapped elements whose labels the requesting query declares.
