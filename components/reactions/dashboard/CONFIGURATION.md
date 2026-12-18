# Dashboard configuration

Kind: `drasi.reaction/dashboard`; input port: `in`; graph-change encoding.
All settings use strict camelCase. Unknown settings and invalid nested
dashboard/widget settings are rejected. No filesystem, cluster or external
service prerequisites exist.

## Settings

All fields are optional. `Live / Pause` means an in-place update after Pause;
`Runtime / Stop` means a retained-object restart; `Runtime / Replace` means
recreation. Every authored field has an explicit published change mark;
derived settings never enter fingerprints. Only the three
fields marked **secret** accept secret references.

| Field | Type | Default / range | Change / boundary |
|---|---|---|---|
| `outputs` | alias map | **derived** `inputLabels`: filled from graph inputs; authors never write it | derived / Replace |
| `host` | string | `127.0.0.1`; literal IPv4/IPv6; external exposure requires auth or explicit opt-in | Runtime / Stop |
| `port` | integer | 3000; 0–65535 (0 selects a free port) | Runtime / Stop |
| `heartbeatIntervalMs` | integer | 30000; 1–3600000 | Live / Pause |
| `dashboards` | array | `[]`; at most 256 dashboards, 256 widgets each | Live / Pause |
| `maxDraftDashboards` | integer | 16; 0–256 (0 disables editing) | Live / Pause |
| `maxSnapshotRows` | integer | 100000; 1–10000000 **per alias**; overflow fails, never truncates | Runtime / Replace |
| `broadcastCapacity` | integer | 1024; 1–1048576 batches | Runtime / Stop |
| `maxSubscribers` | integer | 256; 1–65536 WebSocket sessions | Live / Pause |
| `maxConnections` | integer | 1024; 1–65536 connections | Runtime / Stop |
| `headerReadTimeoutMs` | integer | 10000; 1–600000 | Runtime / Stop |
| `authToken` | **secret** string | absent; at least 16 visible ASCII characters | Live / Pause |
| `authTokenSecondary` | **secret** string | absent; same bounds; requires primary | Live / Pause |
| `allowQueryToken` | boolean | true; URL tokens may appear in proxy logs | Live / Pause |
| `allowUnauthenticated` | boolean | false; explicit external unauthenticated exposure opt-in | Live / Pause |
| `corsAllowedOrigins` | string array | `[]`; up to 64 distinct HTTP(S) origins without paths, or `["*"]` alone | Live / Pause |
| `rateLimitPerSecond` | integer | absent (disabled); 1–1000000 | Live / Pause |
| `rateLimitBurst` | integer | defaults to rate; 1–1000000; requires rate | Live / Pause |
| `tlsCertificatePem` | string | absent; certificate chain, paired with private key | Runtime / Stop |
| `tlsPrivateKeyPem` | **secret** string | absent; matching PEM private key | Runtime / Stop |
| `tlsClientCaPem` | string | absent; PEM trust bundle; requires TLS and enforces client certificates | Runtime / Stop |
| `onPermanentFailure` | `stall` or `skip` | `stall`; graph policy for malformed/unpublishable input | Runtime / Replace |

`configuration()` returns effective defaults and the actual secret values;
Debug is redacted. A view overflow is terminal because a partial materialized
view is not usable, regardless of `onPermanentFailure`.

### Dashboard shape

```json
{
  "port": 3000,
  "dashboards": [{
    "id": "warehouse",
    "name": "Warehouse",
    "gridOptions": {"rowHeight": 70, "margin": 10},
    "widgets": [{
      "id": "items",
      "type": "table",
      "title": "Items",
      "grid": {"x": 0, "y": 0, "w": 12, "h": 4},
      "config": {"query": "inventory", "columns": ["name", "quantity"]}
    }]
  }]
}
```

This author-written config omits `outputs`. The graph definition binds its
producer to this reaction's `in` port with the input label `inventory`.
Aliases are arbitrary generic input labels, not query resource IDs.

Dashboard IDs are lowercase DNS-label-style names, at most 63 characters;
`draft-` is reserved. Names and widget titles have at most 200 characters.
Widget IDs are 1–128 ASCII alphanumeric/underscore/dot/hyphen characters,
starting alphanumeric, unique within a dashboard. Dashboard names are nonempty.
`gridOptions.rowHeight` is 10–1000; `margin` is 0–100.
Grid `x` is 0–11, `w` is 1–12, and `x+w` cannot exceed 12. `y` is 0–1000
and `h` 1–1000.

Every widget config requires `query`, an existing input label. Field names
are at most 256 characters and field lists at most 64 entries.

| Widget `type` | Required config beyond `query` | Optional config |
|---|---|---|
| `line_chart` | `xField`, nonempty `yFields` | `maxPoints` (1–100000) |
| `bar_chart` | `categoryField`, nonempty `valueFields` | — |
| `pie_chart` | `nameField`, `valueField` | — |
| `table` | — | `columns`, `sortBy: {field, order?: "asc"\|"desc"}` |
| `gauge` | `valueField` | `min`, `max`, `aggregation`, `filterField`, `filterValue` |
| `kpi` | `valueField` | `label`, `aggregation`, `filterField`, `filterValue` |
| `text` | `template` (at most 65536 bytes) | — |
| `map` | `latField`, `lngField` | `valueField` |
| `graph` | `nodeField` | `connectsToField`, `nodeLabelField`, `connectsToLabelField`, `nodeCategoryField`, `connectsToCategoryField`, `edgeLabelField`, `valueField`, `layout` (`force` or `circular`) |

Aggregation is `last`, `first`, `sum`, `avg`, `count`, `min`, `max` or
`filter`; filter aggregation requires a nonempty `filterField`, with
`filterValue` optional. Gauge bounds
must be finite with min below max. Text templates are **browser-side
presentation only**, using the preserved UI's Handlebars context and sanitizer;
the reaction does not compile server-side delivery templates or routes.

## Browser protocol

Public: `GET /`, `/index.html`, `/assets/...`. All graph-data/API routes and
`/ws` require the configured token, accepted as `Authorization: Bearer ...`,
the session cookie, or `?access_token=...` when enabled.

- `POST /api/session` JSON `{"token":"..."}` sets the HttpOnly,
  SameSite=Strict cookie; `DELETE /api/session` clears it.
  Opening `/?access_token=...` exchanges a valid token and redirects to `/`.
- `GET /api/info` returns authentication, draft-limit and heartbeat settings.
- `GET /api/dashboards` and `/api/dashboards/{id}` return definitions with
  `source` and `readOnly`. Authored definitions cannot be overwritten/deleted.
- `POST /api/dashboards` and `PUT /api/dashboards/{id}` accept
  `{name, gridOptions?, widgets}` for capped in-memory drafts.
  `DELETE /api/dashboards/{id}` removes a draft.
- `GET /api/queries` returns `{queries:[{name,component,port}]}`.
- `GET /api/queries/{name}/snapshot` returns
  `{query,revision,rows:[{k,v}]}` from the local materialized view.
- `/ws`: send `{"type":"subscribe","queries":["inventory"]}` or
  `{"type":"unsubscribe","queries":["inventory"]}`.

Subscription sends an authoritative
`{type:"query_snapshot",query,revision,rows:[{k,v}]}`, then
`{type:"query_result",query,component,port,sequence,revision,timestamp?,results}`.
Results are `{op:"add",k,data}`, `{op:"update",k,after,before?}`,
`{op:"patch",k,set,removed}` or `{op:"delete",k,data?}`.
Revision is local to this activation; it is not a producer cursor and cannot
be supplied to resume a connection. Lag explicitly triggers a fresh image
and atomically attached tail. Heartbeats are `{type:"heartbeat",ts}`;
definition changes send `{type:"dashboards_changed"}`.

Failures are `query_error` with `query`, `code`, `message`, `retryable`.
Codes include `UNKNOWN_QUERY`, `NOT_READY`, `TOO_LARGE`, `SNAPSHOT_FAILED`,
`INTERRUPTED`; lag also emits an `error` with `code:"LAGGED"` before resync.
HTTP equivalents are 404, 503, 413, 500, 503. Authentication fails with 401;
cross-origin refusal 403; rate limit 429; session cap or pause 503 with
`Retry-After`. No failure is represented by a successful empty snapshot.

## Capabilities and removal

One graph-change input; no outputs. Completion `Accepted`; binds generic
inputs; snapshot starting state on `in`; management modes InPlace and Restart.
No control handler, batching handler, dynamic input-binding handler,
Host output-snapshot reads, persistent state services or durable delivery
claims. All four kind capability claim lists are empty.

Removal stops and joins the listener/sessions. Erase removes no external
state because none is owned. Views and drafts are volatile; export authored
dashboard definitions into graph configuration for persistence.
