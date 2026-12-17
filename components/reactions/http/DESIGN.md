# HTTP reactions: design

`drasi-reaction-http` provides two ComputationGraph factories.
This document describes how they work. [CONFIGURATION.md](CONFIGURATION.md)
lists every setting and how to operate them.

| Factory | Role | Completion profile |
|---|---|---|
| `drasi.reaction/http` | `Component::Reaction` (plain `PluginReaction`) | `Handled` |
| `drasi.reaction/http-delivery` | `Component::DeliveryReaction` (`DeliveryReactionMode::External`) | `DeliveryReaction/External` through the host `DeliveryRunner` |

Both have implementation version `1`, configuration version `1` and plugin
ABI 0.1, and both consume the standard `GraphChangeCodec` schema on their `in`
port from any producer: a source, a continuous model or a query
([reaction input contract](../REACTION-INPUT.md)). The HTTP reaction is the plugin's first
factory.

## Purpose and scope

- **HTTP reaction**: deliver graph changes to an ordinary webhook. Each change
  becomes one request, or, with adaptive batching, each run of changes from
  one output becomes one `{"batch":[...]}` request. Requests may be shaped by
  Handlebars templates (body, URL, method and headers per output and
  operation). A delivery completes when the destination answers a configured
  success status.
- **HTTP delivery reaction**: deliver whole input batches to an endpoint that
  speaks Drasi's confirmation protocol (for example the reference
  `HttpDeliveryEndpoint` in `drasi-http-delivery-receiver`), so that
  operation completion is tracked by the host `DeliveryRunner` and only an
  exact confirmation advances progress.

Neither component owns external state, runs a worker or opens a listener.

## Architecture

```
                 ┌──────────────────── HttpReaction ─────────────────────┐
 host handle ──► │ wire::notifications (alias, sequence, ordinal)    │
 handle_batch    │   │                                               │
                 │   ├─ per change: Renderer ─► Request ─┐           │
                 │   └─ batching:  Renderer ─► items ─► split by     │
                 │                  output / maxRequestBytes / size ─┤
                 │                                                   ▼
                 │   transport::deliver ─► reqwest (rustls, no redirects)
                 │      one attempt; classify (Retry-After hint)      │
                 │   FailurePolicy (strict: fail input / skip: log)   │
                 └────────────────────────────────────────────────────┘

                 ┌──────────────── HttpDeliveryReaction ─────────────┐
 DeliveryRunner ►│ HttpDeliveryHandler: one POST per batch,          │
 (per operation) │ checks 200 + DeliveryBatchIdentity, caches it so  │
                 │ later operations of the batch complete locally    │
                 └────────────────────────────────────────────────────┘
```

| Piece | Location | Responsibility |
|---|---|---|
| `HttpReaction` | `src/component.rs` | Lifecycle hooks, management (assess/apply), rendering, batching, failure policy |
| `HttpReactionConfig` | `src/config.rs` | Fields, published defaults, validation (URLs, headers, secrets, TLS, templates) |
| `Renderer` | `src/render.rs` | Compiles every template once at construction and checks helper names |
| Transport | `src/transport.rs` | Client construction (TLS, pool, timeouts), one delivery attempt, classification, capped body reads |
| `HttpDeliveryReaction`, `HttpDeliveryReactionConfig` | `src/delivery_reaction.rs` | The delivery-reaction factory's component, configuration and management |
| `HttpDeliveryHandler`, `DeliveryRequest` | `src/delivery.rs` | Confirmation protocol client and its request |
| `HttpDeliveryEndpoint` | `drasi-http-delivery-receiver` (`components/http-delivery-receiver`) | Reference receiver an application hosts beside a DrasiLib `DeliveryRunner`; a separate crate, so the plugin does not depend on DrasiLib |
| Per-input outcome, TLS, delivery identity, sanitizing | `network-common` | Shared with the gRPC reaction |

## Input decoding and change projection

`wire::notifications` validates the input port and declared incoming stream,
decodes the standard graph-change batch and yields one notification per change
with its output alias, producer sequence and change ordinal. The notification
JSON is both the default request body and the template context:
`operation` (`ADD`, `REPLACE`, `PATCH`, `DELETE`), `output` (`alias`,
`component`, `port`), `sequence`, `timestamp` (only when the envelope carries
one), `identity`, and only the `element`, `before`, `after`,
`removedProperties` and `effectiveFrom` the record carries. A scheduling control
or recovery frame fails the input; an empty change set sends nothing.

## Delivery profile (HTTP reaction): `Handled`

`handle` returns `Ok` only when every change of the input was delivered (a
configured success status was received). Under `onPermanentFailure: skip`, an
input with a permanently rejected change still delivers its other changes and
then fails permanently, so the graph counts it as skipped. There is no local
queue: a returned `Ok` is never "accepted for later".

Exact duplicate windows (the destination may see the same change again; every
repeat carries the same `x-drasi-delivery-id`):

1. **Retry after an unknown outcome.** A timeout, a connection failure after
   the request was written, or a retryable status (for example a 503 returned
   after the destination applied the effect) fails the input transiently; the
   graph retries it, and the request is sent again with the same delivery ID.
2. **Replay of a failed input.** A transient failure fails the whole input,
   and the graph retries it in place with backoff (see the
   [delivery-failure model](../STANDARD.md#delivery-failures)).
   Changes of that input that were already delivered (earlier single requests,
   or earlier batch chunks) are sent again. Under `skip`, a permanently failed
   batch is redelivered one input at a time to isolate the rejected input.
3. **Crash or cancellation before acknowledgement.** If the process stops, or
   the host drops the in-flight `handle` (Stop with `Abort`, a deadline), after
   the destination completed a request but before the host acknowledged the
   input, the input is replayed in full.

Exact loss windows:

- **None under `strict`.** Every undelivered change fails its input.
- **Under `skip`**, a change (or a batch chunk) whose delivery permanently
  failed, failed to render, or exceeded
  `maxRequestBytes` is logged (sanitized: component, output, sequence and
  error, never the body) and dropped.
- A configured success status is trusted. Adding `202` to
  `successStatusCodes` accepts the destination's own queue as completion; a
  loss inside that queue is invisible to Drasi.

Receivers that must not apply a change twice deduplicate on
`x-drasi-delivery-id`.

## Idempotency key

Every request carries `x-drasi-delivery-id`, built by the shared
`delivery_id(first, last)` from the changes the request carries:

- one change: `{component}/{port}/{incarnation}/{sequence}.{ordinal}`;
- a batch request: `{component}/{port}/{incarnation}/{first sequence}.{ordinal}-{last sequence}.{ordinal}`
  for the run it carries (a run of one change uses the single form).

The incarnation is a decimal `u64` the graph assigns when the producer's
numbering begins: microseconds since the Unix epoch, above every incarnation
assigned or recorded before for that output. A producer that restarts without
keeping its numbering, or is removed and added again with the same ID, gets a
higher one, so its restarted sequences never repeat an earlier identity and
`(incarnation, sequence)` orders the output's changes across runs. It is
always present; it is `0` when the data carries no producer progress marker
(a restartable output whose numbering never begins again, or a starting
state).

The producer's logical sequence and the change ordinal are replayed unchanged,
so the graph's retries and replays carry the same identity. It contains no
transport, retry or configuration identity. A graph retry hands the reaction
the same inputs, and batch requests split only at the output, `adaptive.maxBatchSize`
and `maxRequestBytes` (never at the throughput tier), so a retried batch sends
the same requests with the same IDs. After a configuration change, a replay
after a restart (host collection may group inputs differently), or the
one-input-at-a-time redelivery that isolates a permanent failure, a batch
request may cover a different run than before; deduplicate per change using the
`sequence` (and position) in each item when batching.

## Batching

With `adaptive` and `batchEndpoint`, the factory advertises host
batching (`HostServices::reaction_batching`). The host collects inputs and timers within
`ReactionBatching` (`maxBatchBytes`, at most `min(adaptive.maxBatchSize, 1024)`
inputs, the adaptive operation count and delay) and calls `handle_batch`. The
policy is the shared `AdaptivePolicy::from_settings` in `network-common`, so the
same `adaptive` object batches identically in the HTTP and gRPC reactions. A batch
is accepted whenever it is nonempty and within the host's 1024-input bound,
even if it was collected under an earlier tier or before a Pause update; the
reaction splits it at `adaptive.maxBatchSize`, not at the current tier's
operation target, so its requests do not depend on throughput. The
reaction renders each change to one item (the route's body template, which must
render JSON, or the default notification) and starts a new request when:

- the output changes, so `x-drasi-component`/`x-drasi-port` stay truthful;
- `adaptive.maxBatchSize` items are reached;
- the next item would exceed `maxRequestBytes` (the envelope overhead
  `{"batch":[]}`, 12 bytes, plus each item and one separator).

An item larger than `maxRequestBytes` on its own is a per-change failure
governed by the failure policy. Only body templates apply to batch items; the
batch request is always `POST {baseUrl}{batchEndpoint}`.

## Classification

Each request is sent once. The graph owns retries: it retries a transient
failure of the input in place with exponential backoff (doubling to 30 s), no
sooner than the destination's requested delay (up to 10 minutes), and stops
retrying while the reaction is paused or stopping (see the
[delivery-failure model](../STANDARD.md#delivery-failures)).
`Retry-After` (seconds or HTTP date) on 429 and 503 is returned as the
transient failure's requested delay.

| Outcome | Class |
|---|---|
| Status in `successStatusCodes` | success |
| 5xx, 408, 409, 425, 429 | transient |
| Other 4xx, 1xx/3xx (redirects are never followed), 2xx not in `successStatusCodes` | permanent |
| `reqwest` connect, timeout or in-flight request error | transient |
| Other client errors (builder, body) | permanent |
| Template, URL, header or size failure | permanent, per change |

Classification uses only the status and the `reqwest` error kind, never error
text. Up to 4 KiB of every response body is read, both for connection reuse and
for diagnostics; error bodies are kept sanitized (control characters escaped,
at most 512 bytes). A permanent failure is returned to the failure policy.

The attempt holds no state outside the `handle` future. The host cancels an
in-flight `handle` by dropping that future; this is how an attempt observes
Stop with `Abort` and lifecycle deadlines. A Drain stop waits for the
in-flight attempt, which is bounded by `timeoutMs`.

## Templates

`outputTemplates.routes` (keyed by output alias, or its last dotted segment)
and `outputTemplates.defaultTemplate` select, per operation (`added`,
`updated`, `deleted`), a body `template`, `url`, `method` and `headers`. Every
template string is compiled once at construction by the shared template
engine (`drasi-template-common`); a helper call must name one
of `if`, `unless`, `each`, `with`, `lookup`, `raw`, `log`, `eq`, `ne`, `gt`,
`gte`, `lt`, `lte`, `and`, `or`, `not`, `len` or `json`; partials and decorators
are rejected. Template headers may not name the reserved headers.

Rendering a change never falls back: a failing body, URL or header
template, a rendered URL off the base origin, an invalid rendered header value,
a batch item that does not render JSON, or an oversized body is a per-change
error for the failure policy. Rendering is strict, as in every reaction: a
missing field is a render failure. Values are not HTML-escaped; use
`{{json x}}` for a JSON value.

## Delivery reaction (`drasi.reaction/http-delivery`)

The host `DeliveryRunner` records each input's identity before any effect and
calls the delivery reaction once per operation. On the first operation of a batch the
handler sends one `POST` with `{"version":1,"port":"in","identity":…,"envelope":…}`
(the complete `EnvelopeCodec` JSON envelope), `Authorization` when a token is
configured, and `x-drasi-delivery-id: {identity stream}/{sequence}`. Only HTTP
**200** whose body is exactly the batch's `DeliveryBatchIdentity` confirms the
batch; later operations of the same batch then complete without another
request. Anything else (202, another identity, a malformed or oversized reply)
is a failure.

The delivery reaction makes at most one request per operation and runs no retry
loop of its own; the graph retries a transient failure with backoff, as for the HTTP
reaction. Transport failures (connect, timeout, in flight) and 408, 409, 425,
429 and 5xx rejections are transient, with a 429 or 503 `Retry-After` as the
minimum delay. A confirmation mismatch and other rejections (400, 422, …) are
permanent.

Profile: only the operation in flight can repeat (a lost confirmation resends
the batch with the same identity, which a confirming receiver recognizes).
Its input always requires `exactlyOnceDelivery` (the kind's lists say so),
and it claims nothing else: its delivery progress is the `delivery` slot's
resource, not its own `persistence`, and since the receiver closes the
duplicate window, it does not provide `exactlyOnceDelivery` to its
destination. The HTTP reaction claims nothing. The
receiver contract, including how `HttpDeliveryEndpoint` derives the identity
again from its configured delivery scope, is described in
[NETWORK.md](../../network-common/NETWORK.md#opt-in-http-completion-service).

## Owned and borrowed state

Neither component owns destination state. Delivery progress for the delivery reaction
belongs to the host runner. Neither declares `erases_owned_state`: an erasing
disposal has nothing to remove and repeats safely.

## Lifecycle

| Hook | HTTP reaction | Delivery reaction |
|---|---|---|
| `initialize` | Nothing to bind: templates, headers, secrets and TLS material were validated at construction. | Same. |
| `start` | Builds the client (rustls, private CA, client identity, connect timeout, pool, no redirects). A pre-cancelled Start returns `Cancelled`, builds nothing and leaves the reaction startable. A second Start is refused. | Builds the client and handler; same cancellation rule. |
| `pause` | Succeeds: the reaction has no worker, the host calls no `handle` while paused and waits for the in-flight one. Marks the in-place update boundary. | Same; the runner calls no handler while paused. |
| `resume` | Clears the pause mark. | Same. |
| `stop` | Drops the client and its pooled connections. The in-flight delivery belongs to the host's `handle` future: Drain lets it finish (bounded by `timeoutMs`), Abort drops it. `handle` fails while stopped. | Drops the handler and its cached confirmation. |
| `dispose` | Drops any client; `Preserve` and `Erase` are idempotent no-ops. | Same. |
| `handle` failure | Leaves the reaction ready: the same input can be retried without Stop/Start. | Same. |

## Management

Updates are planned from the fingerprints the schema's
[change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)
give: a `live` field changes no fingerprint and is applied where the live
object takes it, a `runtime` field restarts or recreates the component keeping
its state, and a `state` field recreates it with its state reset. The live
object's `PluginManagement::assess` may only lower the boundary within that
class, and `apply` checks it again.
Both live objects export `PluginManagement` with the same pure classification;
the strongest boundary among the changed fields wins. Pause fields are `live`,
Stop fields `runtime`; `onPermanentFailure` is `runtime`, and `outputs` is in
no fingerprint but taken by no live object.

HTTP reaction:

- **Pause (InPlace):** `outputTemplates`, `headers`, `secretHeaders`, `token`,
  `timeoutMs`, `maxRequestBytes`,
  `successStatusCodes` — everything read per delivery — and the `adaptive`
  bounds and `maxBatchBytes`, because the host reads `batching()` before every
  collection. `onPermanentFailure` is a Replace: it is part of the description
  the graph captured.
- **Stop (Restart):** `url`, `baseUrl`, `batchEndpoint` (so enabling or
  disabling `adaptive` restarts), TLS fields, `connectTimeoutMs`,
  `poolIdleTimeoutMs`, `poolMaxIdlePerHost`.
- **Replace (Recreate):** the input labels (`outputs`), or changed input bindings.

Delivery reaction: Pause for `token`, `timeoutMs`, `maxMessageBytes`; Stop for
`url`, TLS fields and `connectTimeoutMs`.

Assessment parses and validates the proposed configuration (for the reaction,
against the proposed incoming edges) and errs when it is invalid. `apply`
re-parses both configurations, refuses when the current one no longer matches
the object, re-assesses and refuses a plan that no longer matches (with the
boundary now required), refuses a weaker boundary than required, and requires
a completed Pause (in place) or a stopped object (restart). A refused apply
changes nothing. An in-place apply swaps the rendering state and headers in one
assignment; a restart apply also rebuilds the batching policy, and the next
Start builds the new client.

## Security model

- **Secrets:** `token`, `secretHeaders` and `tlsClientPrivateKeyPem` are secret
  configuration fields (hosts accept only secret references for them).
  `configuration()` returns resolved values because it is the persistence
  hook; `Debug` output redacts them; header values built from them are marked
  sensitive.
- **Reserved headers:** `x-drasi-component`, `x-drasi-port` and
  `x-drasi-delivery-id` are set by the reaction and rejected in `headers`,
  `secretHeaders` and template headers. `authorization` cannot be configured
  together with `token`.
- **Destinations:** rendered URLs must stay on the base origin; redirects are
  never followed; URLs with credentials or fragments are rejected.
- **TLS:** rustls; `tlsCaPem` adds trusted roots to the built-in roots;
  `tlsClientCertificatePem`/`tlsClientPrivateKeyPem` enable mutual TLS. PEM
  documents are parsed and paired at construction.
- **Logs:** the reaction never logs bodies or secrets. Logged fields (outputs,
  delivery IDs, errors, response bodies) are sanitized and capped. The
  reference receiver logs internal causes and returns only a generic message
  per status.

## Observability

Logs go through the `log` facade, with the module path as the target; a
dynamically loaded library forwards them to the host's logger through the
SDK's logging bridge. The graph logs each retry of an input; skips are logged at
warning level with component, output, delivery ID or sequence and the
sanitized error.

## Known limitations

- No metrics yet (deliveries, retries, skips, latency); only logs.
- Pause relies on the host not calling `handle` while paused; the reaction
  does not refuse a call made during pause.
- Batch delivery IDs name runs whose boundaries can differ after a replay;
  per-item deduplication needs the item's `sequence` and position.
- `secretHeaders` is a map whose values are secret: each value is a secret
  reference, or the whole map is one reference to a JSON secret.
- Response bodies are read only up to 4 KiB; a larger success body is
  discarded with its connection.
- The delivery reaction has no headers option and uses the default pool settings.
