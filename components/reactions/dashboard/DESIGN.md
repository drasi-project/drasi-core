# Dashboard design

## Scope and input contract

The reaction presents any graph-change producer in a browser. Its single
`in` port has the graph-change schema. Aliases come from generic input bindings
through `ReactionOutputs::from_inputs`; no query annotations, Kubernetes API,
resource names or assumed producer identities are inspected.

`GraphChangeBatch::from_envelope` decodes each input. A row is the element's
property map, keyed by namespace (escaping `%` and `/`), `/`, and opaque ID.
Inserts set complete rows; replacements discard absent properties; patches
set the supplied properties and remove the named ones; deletes remove the
identity. The browser receives the same add/update/patch/delete operations.
Notifications include the actual producing component, port, alias, envelope
sequence and optional timestamp.

## Starting state and atomic handover

The factory declares `Capabilities::snapshot_inputs = ["in"]` and returns a
`SnapshotReader` only for `in`. Every activation begins with empty views.
The first snapshot envelope of a stream replaces that alias's view; subsequent
chunks extend it. `complete_starting_state` marks the input ready, including
when the producer has no state. Before that boundary reads return `NOT_READY`.
The Host owns snapshot-to-input-tail ordering; the reaction does not reimplement
that protocol.

One mutex guards all alias row maps, failures, a local revision and the broadcast
sender. An input stages a complete new map before committing it and publishing
its notification under that mutex. Browser subscriptions, under the **same
mutex**, clone the current images and revision and attach a broadcast receiver.
Therefore every update is either reflected in the image or available in its
tail, never lost between two synchronization boundaries. This local revision
is not a producer position or a resumable cursor.

Each alias is bounded by `maxSnapshotRows`. Crossing the bound returns an error
and invalidates reads of the view; it never truncates or returns a successful
partial snapshot. The graph receives a terminal lifecycle failure for an
unusable materialized view. Restart and fresh starting state rebuild it.
Malformed graph data and unknown bound streams are permanent delivery failures;
the graph applies `onPermanentFailure`. No external request retries exist.

Broadcast retention is bounded by `broadcastCapacity`. On lag, a browser gets
an explicit `LAGGED` message and a new atomic snapshot-plus-tail subscription
to its current selected aliases. It never keeps applying a known-incomplete
tail. New subscriptions also replace the browser's authoritative image.
Not-ready reads retry at a bounded 250 ms cadence; a permanent view failure
stops that subscription until the browser subscribes again.

## Completion, duplicates, loss and batching

`Accepted` means the input changed the local view and entered its volatile
broadcast, not that any browser received it. There are no Host-collected
batches, remote delivery IDs, destination receipts or durable identity claims.
Every envelope is one atomic view update. A retried envelope may repeat a
notification; absolute row sets, property sets/removals and deletes converge.
There is no exactly-once UI notification claim.

A process crash loses views, pending notifications and drafts. At the next
Start the Host reseeds views from current producer state, where available.
Producers that keep no starting state contribute only subsequent changes.
Slow or disconnected browsers may lose notifications but reattach from the
current local image. Browser chart history is presentation state, not a durable
event log.

## Lifecycle and ownership

- **Declare/create:** pure validation, alias resolution and settings
  construction only; no file reads, sockets or workers.
- **Initialize:** no external prerequisite.
- **Start:** refuses repeated starts; cancellation/deadline bounds binding.
  Builds TLS using shared listener settings, binds loopback by default and
  spawns the shared HTTP listener as an SDK-owned worker. Each activation
  owns its cancellation token, bounded views, broadcast and session tracker.
- **Pause:** the shared `RequestGate` refuses new API requests, token/session
  exchanges, subscriptions and reads, then settles requests already admitted.
  A failed/cancelled Pause reopens the gate. Existing sessions remain connected;
  heartbeat/data work is suspended and subscriptions resynchronize on Resume.
- **Resume:** reopens the gate and wakes sessions, which recheck their
  credentials and reload live heartbeat settings.
- **Stop:** cancels sessions and listener, closes the session task tracker,
  joins the SDK-owned worker and waits for sessions. Abort also aborts the
  listener. A deadline failure retains ownership for a cleanup retry.
  Previously reported worker failures are logged at debug, not re-reported
  as Stop failures.
- **Dispose:** requires Stop. No persistent or external state is owned;
  Preserve and Erase are both idempotent no-ops.

Draft dashboards belong to the component object and survive activations and
retained-object updates, but not recreation or process exit. Authored
definitions are borrowed configuration, never written or erased.

## Management

Assessment is pure and revalidates proposed settings and bindings. Apply
confirms current configuration, the accepted plan and the required completed
Pause/Stop before constructing and swapping whole validated settings.

Per-request settings (definitions, draft/session limits, heartbeat, token
rotation, CORS, rate limits and URL-token opt-in) apply at Pause. Address,
port, TLS, connection cap, header deadline and broadcast retention need Stop.
Input bindings, derived aliases, row bound and permanent-failure policy
replace the object. Field change marks publish these classifications.

## Security

The shared `ListenerSettings` and HTTP listener supply literal-address binding,
connection caps, header/TLS handshake deadline, TLS/mTLS, bearer token
validation and bounded per-peer rate limiting. External exposure requires a
token or explicit `allowUnauthenticated`; loopback is the default.

UI assets are public but contain no graph data. Every API and WebSocket route
is authenticated when a token is configured. Primary and secondary tokens
support rotation. Login exchanges a token for an HttpOnly, SameSite=Strict
cookie, Secure on TLS. Optional URL tokens redirect to a token-free page;
disable them when proxy URL logging is unacceptable. TLS termination may
use `X-Forwarded-Proto` to add Secure; forwarded addresses are not trusted as
peer identity for rate limits.

CORS defaults to same-origin only. Cross-origin WebSocket handshakes and writes
are rejected unless their origin is allowed. Mutating bodies require JSON,
forcing browser cross-origin preflight. Preflights and failed authentication
are rate limited. API bodies are at most 1 MiB; WebSocket client frames and
messages at most 64 KiB; session and connection caps are independent.
Responses send no-sniff, no-referrer, frame-denial and no-store defaults.
The UI's content policy allows only local scripts/connections, with
`unsafe-eval` for browser Handlebars and inline styling used by widgets.
Existing UI sanitization and all vendored assets/notices are retained.

Secrets use `SecretString` and redacted Debug. `configuration()` deliberately
returns the actual persisted configuration; it is not an operator log hook.
Do not expose a loopback-only plaintext deployment across an untrusted proxy.

## Observability and limitations

SDK hooks/workers use component-scoped logging; start records the bound address.
The Host records input failures/retries and lifecycle health. Browser errors
are explicit typed codes and HTTP statuses, never empty-success fallbacks.
Request rejections do not log bearer tokens.

Memory scales with bound aliases times `maxSnapshotRows`, plus bounded
broadcast retention and capped sessions/drafts. Row contents have no separate
byte cap: choose limits appropriate for the producer's payload size. Cloning
large views briefly holds the synchronization boundary. There is no durable
draft storage, query execution API, cross-browser edit locking, browser
delivery guarantee or resumable event history.

The SDK's linked ReactionConformance runner currently does not close snapshot
starting state itself. Its test adapter explicitly supplies that missing Host
boundary after Start; production readiness checks are unchanged. Focused
tests exercise the actual snapshot reader and readiness boundary separately.
