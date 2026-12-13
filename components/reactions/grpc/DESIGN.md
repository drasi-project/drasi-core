# gRPC reaction: design

`drasi.network/grpc-reaction` sends graph changes to a gRPC receiver. This
document describes how it works. [CONFIGURATION.md](CONFIGURATION.md) lists
every setting and how to operate the reaction.

## Purpose and scope

The reaction is a client of one unary RPC from `drasi-grpc-common`'s reaction
protocol:

```
service ChangeService {
  rpc ProcessChanges(ProcessChangesRequest) returns (ProcessResultsResponse);
}
ProcessChangesRequest  { ChangeBatch changes; map<string,string> metadata; }
ChangeBatch            { OutputIdentity output; repeated Change changes; Timestamp timestamp; }
ProcessResultsResponse { bool success; string message; string error; uint32 items_processed; }
```

Each `Change` states its `operation` (`ADD`, `REPLACE`, `PATCH`, `DELETE`),
canonical `identity`, optional `element` shape, optional typed `before` and
`after` images (a patch's `after` holds only the properties it sets), a
patch's `removed_properties`, the producer `sequence`, the envelope
`timestamp` when there is one, and a `payload` (the canonical change JSON, a
rendered template, or nothing; see `outputFormat`). The projection is the
shared truthful change projection of [REACTION-INPUT.md](../REACTION-INPUT.md); no query
annotation is read, so source, continuous model and query outputs are sent the same
way.

## Architecture

```
 host ─► handle / handle_batch (one at a time, &mut self)
           │
           ▼
   decode every input (network-common::wire)            ── malformed input: error
           │
           ▼
   project every change: templates (render.rs) ─► protobuf Change ─► request metadata
           │                                      per-change failure ─► permanent
           ▼
   group: same output and metadata, ≤ item limit, ≤ maxRequestBytes (incl. delivery id)
           │
           ▼
   per request: x-drasi-delivery-id ─► ProcessChanges (one attempt) ─► classify (transport.rs)
           │                         transient failure: rebuild the channel if needed
           ▼
   exact acknowledgement ─► next request ─► Ok (Handled)
```

| Piece | Location | Responsibility |
|---|---|---|
| `GrpcReactionFactory` | `src/lib.rs` | Metadata, capabilities, creation, factory assessment |
| `GrpcReactionConfig` | `src/config.rs` | Fields, defaults, validation, published definition |
| `GrpcReaction` | `src/component.rs` | Lifecycle, management, projection, grouping, delivery |
| `Renderer` | `src/render.rs` | Templates compiled at construction; routing; strict rendering |
| Transport | `src/transport.rs` | tonic endpoint (TLS, keepalive, timeouts), client, status classification |
| Per-input outcome | `network-common/src/outcome.rs` | Applies `onPermanentFailure` to the changes of one input |

There are no workers: all work happens inside the host's awaited `handle`.

## Acknowledgement rule

A request completes only when the receiver returns `success=true` **and**
`items_processed` equals the number of changes in the request. Anything else
is a failure:

| Response | Handling |
|---|---|
| `success=true`, exact count | Complete; the next request is sent |
| `success=true`, other count (zero, partial or excessive) | Incomplete. Permanent: not retried (a resend would repeat the processed part); governed by `onPermanentFailure` |
| `success=false` | Permanent rejection. Not retried; governed by `onPermanentFailure`. The receiver's `error` is logged sanitized |
| gRPC status | Classified below |

`handle` returns `Ok` only after every request of the input has completed, or
been permanently rejected under `onPermanentFailure: skip`, in which case the
input then fails permanently and the graph counts it as skipped. The receiver must not
acknowledge before its effect is durable if the deployment relies on
`Handled`.

## Batching

Batching is host-owned (`PluginReaction::batching`): the reaction never queues an
input privately or acknowledges it early.

- Fixed mode (`maxBatchSize` > 1, `batchFlushTimeoutMs`) and adaptive mode
  (the shared `adaptive` object, throughput-driven between the minimum and
  maximum by the same `AdaptivePolicy` as the HTTP reaction) publish a `ReactionBatching` policy. The host re-reads it before each
  batch, so an in-place update takes effect at the next batch. The host
  contract caps one batch at 1024 inputs; `maxBatchSize` above 1024 still caps the
  changes per request at `maxBatchSize`.
- `maxBatchSize` 1 (the default) publishes no policy: each input is handled
  alone, with no batching state.
- Every input of a host batch is decoded and projected first. Changes are then
  grouped into requests: one output (alias, component, port) and one set of
  request metadata per request, at most the item limit (`maxBatchSize`, or
  `adaptive.maxBatchSize`, never the current throughput tier), and at most
  `maxRequestBytes` encoded including the delivery-id entry. The grouping
  depends only on the inputs and the configuration, so a graph retry of the
  same inputs sends the same requests with the same delivery IDs. A change of output
  or rendered metadata starts a new request; order is never changed.
- A single change larger than `maxRequestBytes` is a permanent failure of
  that change.
- `handle_batch` accepts any nonempty batch, including one collected under a
  previous policy, because requests are split by the current configuration's
  limits.

## Delivery profile: `Handled`

The reaction declares `ReactionCompletion::Handled`: the receiver confirmed the
effect before `handle` returned. It is at-least-once, not exactly-once.

**Duplicate windows** (the same delivery id is sent again):

1. A graph retry after a timeout, `CANCELLED`, `UNAVAILABLE`, `UNKNOWN`,
   `INTERNAL`, `ABORTED` or `RESOURCE_EXHAUSTED`, when the receiver had in
   fact processed the request (for example the reply was lost).
2. A graph retry of an input that failed under `strict`: requests of that input
   that had already completed are sent again.
3. A crash, Abort or host cancellation after the receiver processed a request
   but before the host recorded the input as complete.
4. The host replaying retained input after a restart.

**Loss windows:** none under `strict`. Under `skip`, an input whose delivery
failed (permanent status, rejection, incomplete count,
template failure, oversized change) is completed without being delivered and
logged at warning level. That is deliberate, not accidental, loss.

A multi-request input is not atomic: a failure part way through leaves the
earlier requests delivered.

## Idempotency key

Every request carries `x-drasi-delivery-id`, both as gRPC metadata (a header)
and in the request's `metadata` map:

- `{component}/{port}/{incarnation}/{sequence}.{ordinal}` for a single change;
- `{component}/{port}/{incarnation}/{s1}.{o1}-{s2}.{o2}` for a contiguous run.

`component`/`port` name the real producing output, `incarnation` the decimal
`u64` the graph assigned when the producer's numbering began (microseconds
since the Unix epoch, above every earlier one of that output), `sequence` the
producer's logical sequence and `ordinal` the change's position within it. A
producer that restarts without keeping its numbering, or is removed and added
again with the same ID, gets a higher incarnation, so its restarted sequences
never repeat an earlier identity and `(incarnation, sequence)` orders the
output's changes across runs. The incarnation is always present: `0` when the
data carries no producer progress marker (a restartable output whose
numbering never begins again, or a starting state).
The identity is built by `network-common::config::delivery_id`; it contains no
transport, retry or configuration identity, so the graph's in-place retries
and replays of the same changes carry the same value. A receiver deduplicates
by remembering processed ids (or the highest `(incarnation, sequence, ordinal)`
per `component/port`). If the batching settings change between an attempt and its
replay, or the graph redelivers a batch one input at a time to isolate a
permanent failure, the same changes can be grouped differently and carry
different range ids; a receiver that needs exact deduplication across such changes should
track per-change `(component, port, sequence, ordinal)` from the items
themselves (`Change.sequence` plus position).

`drasi.network/grpc-delivery` sends a different identity; see the next
section.

## Delivery reaction (`drasi.network/grpc-delivery`)

The same projection, transport and classification, with the host's delivery
tracking (`HostServices::delivery_reaction`, `External`). The host
`DeliveryRunner` records each input's identity in its ledger on the
component's store before any effect and calls the reaction once per
operation; the reaction sends that operation's change as one
`ProcessChanges` request. The operation completes only on `success=true`
with `items_processed == 1`, and the runner then records it, so:

- **Duplicate window:** only the operation in flight when the process, the
  connection or the call failed (the receiver processed it but the
  acknowledgement was lost, or the process died before the runner recorded
  it). A replay after a restart repeats no operation the runner recorded.
- **Loss window:** none under `stall`. Under `skip`, an operation that can
  never be delivered is settled as skipped (`DeliveryFailure::skipped`): the
  ledger records it as completed and the graph counts it.

`x-drasi-delivery-id` is the operation's `DeliveryItem::id`
(`drasi-delivery-v1-<sha256>`), derived from the subscriber, the producing
stream and producer, the producer's sequence and the change's ordinal. It is
the same for every retry and replay of the operation and differs across a
durable query's output generations, so a receiver that keeps the IDs it has
processed closes the remaining window. Its input always requires
`exactlyOnceDelivery` (the kind's lists say so): a producer without a durable
output identity is refused when the edge is bound. It claims nothing else:
its delivery progress is the `delivery` slot's resource, not its own
`persistence`, and since only a receiver that keeps the IDs closes the
duplicate window, it does not provide `exactlyOnceDelivery` to its
destination. There is no host batching; a delivery reaction cannot also
declare Host-owned batching.

## Classification

Each request is sent once. The graph owns retries: it retries a transient
failure of the input in place with exponential backoff (doubling to 30 s), no
sooner than the receiver's requested delay (up to 10 minutes), and stops
retrying while the reaction is paused or stopping (see the
[delivery-failure model](../REACTION-GUIDE.md#delivery-failures)).
Failures are classified by `tonic::Code`, never by message text
(`transport::classify`):

| Code | Class | New channel | Requested delay returned |
|---|---|---|---|
| `UNAVAILABLE` (includes connection failures) | transient | yes | yes |
| `UNKNOWN`, `INTERNAL` (transport and HTTP/2 errors map here) | transient | yes | no |
| `DEADLINE_EXCEEDED`, `CANCELLED` (tonic reports the expiry of the call's own deadline as `CANCELLED`) | transient | yes | no |
| `RESOURCE_EXHAUSTED` | transient | no | yes |
| `ABORTED` | transient | no | no |
| `INVALID_ARGUMENT`, `UNAUTHENTICATED`, `PERMISSION_DENIED`, `UNIMPLEMENTED`, `FAILED_PRECONDITION`, `NOT_FOUND`, `ALREADY_EXISTS`, `OUT_OF_RANGE`, `DATA_LOSS` | permanent | – | – |

- `UNKNOWN` and `INTERNAL` are transient because tonic reports broken pipes,
  resets and protocol errors with them; a receiver bug that always returns
  `INTERNAL` is retried by the graph until the reaction is paused or stopped.
- A "new channel" is a fresh lazily connected tonic channel, built when the
  failure is classified, which replaces a connection that may be half-closed
  or draining after `GOAWAY` before the graph's next attempt.
- The requested delay comes from `grpc-retry-pushback-ms` (milliseconds) or
  `retry-after` (seconds or an HTTP date) response metadata and is returned
  with the transient failure. gRPC `RetryInfo` status details are not decoded.
- Timeouts: each call has one deadline, `timeoutMs`, sent to the receiver as
  `grpc-timeout` and enforced by tonic. Connection setup is bounded separately
  by `connectTimeoutMs`. One attempt therefore lasts at most
  `connectTimeoutMs + timeoutMs`.
- The attempt keeps no state outside the `handle` future. The host cancels
  an in-flight delivery by dropping that future (Stop with `Abort`, or a
  deadline), which also ends any connection attempt at once.

## Lifecycle

| Hook | Behaviour |
|---|---|
| `initialize` | Nothing to contact. Templates, routes, metadata and TLS material are compiled and validated at construction, so an invalid configuration fails creation. |
| `start` | A pre-cancelled Start returns a `Cancelled` lifecycle error and leaves the reaction startable. A second Start while running is refused. By default (`requireConnectedAtStart: false`) Start builds a lazy channel and returns without contacting the receiver: a receiver that is down is a delivery failure, not a Start failure. With `requireConnectedAtStart: true`, Start makes one connection attempt (bounded by `connectTimeoutMs`) and returns `Cancelled` when its cancellation is requested or a retryable error when its deadline passes or the attempt fails; the reaction then stays stopped and startable. |
| `pause` | Succeeds (host-driven). The reaction owns no worker; the host calls no `handle` while paused and settles the in-flight one first. That in-flight attempt is bounded by `timeoutMs`. |
| `resume` | Clears the pause flag. |
| `stop` | Closes the channel. `Drain` and `Abort` both complete at once, because no delivery runs concurrently with Stop: the host awaits (Drain) or drops (Abort) the in-flight `handle` first. Stop before Start succeeds. A later `handle` is refused until Start. |
| `dispose` | The reaction owns no destination-side state. `Preserve` and `Erase` are idempotent no-ops; `erases_owned_state` is declared, so the host may request `Erase`, which has nothing to remove. |
| `handle` / `handle_batch` | As above. A failure leaves the reaction able to retry the same input without Stop/Start: nothing is latched, and a broken channel was already rebuilt when its failure was classified. |

Readiness is not reported through a status channel: the SDK offers reactions no
status API besides upstream control notifications, which are not used. A
receiver that is down is visible as failing deliveries and warning logs.

## Management

`component::plan` classifies every field by the weakest safe boundary:

- **Pause (in place):** `metadata`, `secretMetadata`, `timeoutMs`,
  batching (`maxBatchSize`,
  `batchFlushTimeoutMs`, `adaptive`, `maxBatchBytes`), `outputTemplates`,
  `outputFormat`, and `requireConnectedAtStart` (read only by the next Start).
  These are read per delivery and are swapped as one set.
- **Stop (restart):** `endpoint`, TLS fields, `connectTimeoutMs`,
  `keepAliveIntervalMs`, `keepAliveTimeoutMs`, `compression`,
  `maxRequestBytes`. These are bound into the channel and client at Start.
- **Replace:** `outputs` aliases, `onPermanentFailure`, and any change to the bound inputs
  (`update::inputs_changed`; live rebinding is a host decision, CW-94).

The factory and the live object use the same pure assessment. `apply`
re-parses both configurations, refuses if the live configuration is not the
assessed current one, re-assesses and refuses with `now_requires` if the plan
changed, requires a completed Pause (or a stopped reaction) for in-place updates
and a stopped reaction for restart updates, and builds the complete new delivery
settings before changing anything, so a refused apply leaves the reaction
unchanged.

## Security model

- **Transport:** `grpc://`/`http://` is plaintext. `grpcs://`/`https://` uses
  TLS through tonic with the ring provider. Server certificates are verified
  against the bundled Mozilla root set (`webpki-roots`, not the operating
  system store) plus `tlsCaPem`. `tlsDomainName` overrides the name verified
  (for connecting by IP address). A client certificate and key enable mutual
  TLS. TLS settings on a plaintext endpoint are rejected rather than ignored.
- **Credentials:** `secretMetadata` (for example `authorization`) and
  `tlsClientPrivateKeyPem` are secret fields: hosts accept only secret
  references for them, `Debug` redacts them, and secret metadata is sent only
  as request headers, never in the request's `metadata` map and never logged.
  `configuration()` returns them because it is the persistence hook.
- **Reserved metadata:** `x-drasi-component`, `x-drasi-port` and
  `x-drasi-delivery-id` are set by the reaction; configuration and templates
  cannot set them. Template metadata names are checked at construction;
  rendered values are checked per change.
- **Logs:** receiver error text, status messages and output names are
  sanitized (control characters escaped, 512-byte cap). Bodies and secret
  values are never logged.
- **Resource bounds:** `maxRequestBytes` bounds each encoded request and the
  decoded response; `maxBatchBytes` bounds host collection; HTTP/2 keepalive
  pings (default every 30 s while a call is open, 20 s timeout) detect dead
  connections. Keepalive is not sent on idle connections, which avoids
  `too_many_pings` `GOAWAY` from receivers with default ping policies.

## Observability

Logging uses the `log` facade; loaded as a library, the SDK's logging bridge
forwards records to the host's logger.
The graph logs each retry of an input; skips under `onPermanentFailure: skip` log at
warning level with the output, sequence and sanitized error. There are no
metrics yet (X-11).

## Known limitations

- The `ChangeService` acknowledgement does not echo a delivery identity.
  `drasi.network/grpc-delivery` therefore confirms each operation by its own
  one-change request's exact acknowledgement, not by a batch identity the
  receiver returns, and sends one request per change.
- An in-flight attempt is not interrupted by Pause; Pause waits for it, bounded
  by `timeoutMs`. Stop with `Abort` interrupts it immediately.
- gRPC `RetryInfo` status details are not decoded; only the metadata hints
  above are honoured.
- Compression is gzip only, and the receiver must accept gzip when it is
  enabled (otherwise every call fails with `UNIMPLEMENTED`, a permanent error).
- No readiness status or metrics are published.
- The adaptive batching throughput window restarts at an in-place update.
