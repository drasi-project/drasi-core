# Reaction standard

This guide states what a production reaction (`PluginComponent` +
`PluginReaction`, or a `DeliveryHandler` delivery reaction) must do beyond
compiling against the plugin SDK (`drasi_plugin_abi::ABI_VERSION`). It applies
to every crate in this directory. The HTTP, gRPC, SSE and log reactions are the
reference implementations. The general rules in the
[source standard](../sources/STANDARD.md) for management, configuration, errors
and documentation apply unchanged. This guide records what is different for
reactions. A reaction's kind is written `<publisher>.reaction/<name>`, for
example `drasi.reaction/http`, and the SDK refuses a kind whose role segment is
not `reaction`.

## Lifecycle hooks

| Hook | Required behaviour |
|---|---|
| `initialize` | Nothing to do for the reactions here (`passive_lifecycle!(initialize)` or `nothing_to_do()`): templates, validators and routes are compiled and resolved against the bound inputs at construction (`Factory::create`) and checked in `Factory::declare`, so a bad configuration is refused before the object exists. Open no connections, bind no listeners, start no workers. |
| `start` | Observe `ctx.cancellation()` and `ctx.deadline()` across every connect, retry and readiness wait. A connection loop must not outlive the start budget. Prefer lazy connection: a destination that is down is a delivery failure, not a start failure, unless the configuration explicitly requires a connection at start. A cancelled start leaves nothing running and the object startable. |
| `pause` | **Host-driven reactions** (no worker of their own: HTTP, gRPC, log) may succeed and need no gate. The host calls no `handle` while paused and lets the in-flight one settle before Pause returns. **Reactions with workers** must gate them, or return `lifecycle::unsupported(...)`: a reporting worker with the SDK's `ActivationScope` and `PauseGate` (the profiler; see the source guide), a listener with `drasi_network_common::gate::RequestGate` (SSE: new subscriptions and snapshot reads are refused and reads in flight settle before Pause returns, while connected subscribers stay connected and receive only keep-alive comments). Never return success while a worker still delivers data. |
| `resume` | Reopen exactly what Pause closed. |
| `stop` | `Drain`: let the in-flight delivery or connection finish within `ctx.deadline()`, then close. `Abort`: cancel promptly. On expiry, return a retryable error and keep ownership (`join_owned_worker_gracefully` for servers). Never report an earlier delivery failure, or a worker panic already reported through the SDK, as a Stop failure. |
| `dispose` | Implement both intents. Under `Erase`, remove exactly the destination-side state the reaction owns (cursor rows, sender ledgers), idempotently, and declare `erases_owned_state`. Every deletion requests `Erase`; a reaction that owns nothing completes it as a no-op. The conformance kit's `erase` scenario requires the declaration, so the HTTP, gRPC, SSE and log reactions declare it although they own nothing. |
| `handle` / `handle_batch` | Return `Ok` only when the declared completion is met (see below). A failure must leave the reaction able to retry the same input without Stop and Start; never latch an "interrupted" flag. A handler holds no state outside its future, because the host cancels an in-flight handle by dropping it. |

## Declared services

A reaction declares its Host services once, in `Capabilities::services`:
`delivery_reaction` (the `External` or `Transactional` mode below),
`reaction_batching` (Host-collected batches), `output_snapshot_reads`,
`activation_credentials` (with `Factory::activation_credentials`),
`credentials` (credentials on request during an activation, through
`ServiceBindings::credentials`) and `component_state` (durable key-value state
kept by the Host in the state store bound to the reaction's `state` slot,
erased by the Host on an erasing disposal; use it for application data such as
remote task IDs, not for delivery progress, which the Host owns). Every bound
service reaches `Factory::create` together in `ServiceBindings`. A delivery
reaction cannot also declare Host-owned batching; any other combination may be
declared and bound together.

## Capabilities and change classes

A reaction publishes its kind's four lists (`FactoryMetadata::with_kind_capabilities`)
and declares each instance's claims in `Factory::declare`, which also applies the
rules `create` applies (aliases and routes against the bound inputs), each
refusal naming its setting:

- A reaction that keys delivery on producer identity requires it of its inputs:
  `exactlyOnceDelivery` (exactly once) or a volatile `outputIdentity` (at least
  once). A delivery reaction's progress is the `delivery` slot's resource, not
  its own state, so it does not provide `persistence`; a reaction whose own
  state survives a restart (the durable bridge sender's mapping file) does.
- A reaction that commits each effect with its own receipt in the destination
  provides `exactlyOnceDelivery` at the component (the stored-procedure
  reactions under `exactlyOnce`).
- A reaction that keeps state outside the graph named after its component ID
  (destination cursor rows, a mapping file) requires `stableComponentIds`.
- An instance with a bound identity requires `identity`. Secret references
  and the common fields (`delivery`, `initialState`, ...) are DrasiLib's to
  declare.
- Never declare a storage service. The Host states the one it uses of each
  slot it serves a Host service from: `keyValueState` of `delivery`, `state`
  and `input_progress`, while the slot is bound.

Every published field carries its change class (`Field::change`): `live` only
when the reaction applies the change in place (its planner's Pause boundary),
`runtime` when it is rebuilt with its state kept, `state` when its stored state
no longer applies. Each crate checks its kinds with the shared test support in
[`testing/declaration.rs`](testing/declaration.rs): the lists, the claims per
configuration, every refusal's setting, and that each field has an explicit
class that moves the fingerprints as it says, with a `live` class only in a
kind whose live component applies changes in place.

## Starting state

A reaction that keeps its inputs' current results (a view, a cache) lists those
inputs in `Capabilities::snapshot_inputs` and returns a `SnapshotReader` for
each from `PluginReaction::snapshot_reader`. The graph then connects each such
input to its producers' current contents like a continuous model's bootstrap:
at each start the Host hands the handler that starting state and ends it
(`complete_starting_state`, also when the producers gave none), then the
changes after it, with no gap and no duplicate. A reaction that declares none
receives changes only, and may read current output on demand through the
`output_snapshot_reads` service. The `drasi.reaction/test-results-view` test
reaction (`components/testing`) and the volatile bridge reaction, which
carries its producer's contents to another instance, are examples.

## Delivery profile

Each reaction declares exactly one delivery profile, documents its duplicate and
loss windows in `DESIGN.md`, and tests it:

| Profile | Meaning |
|---|---|
| `Accepted` | Accepted into a local volatile buffer (SSE). Nothing is retained for subscribers that are not connected. |
| `Handled` | The destination completed the effect before `handle` returned. A crash before the host records completion can repeat the input, and a multi-change input can repeat its completed changes. |
| `DeliveryReactionMode::External` | For an exactly-once input the host `DeliveryRunner` records the input first and advances only the completed operation prefix, so only the operation in flight can repeat. For an at-least-once input the host keeps no ledger: it hands over the operations in order, and the reaction's destination cursor deduplicates a redelivery. |
| `DeliveryReactionMode::Transactional` | The handler's business state and one operation's completion commit in one host transaction, with no external effects. It supports only `stall` and cannot declare control or readiness. No plugin in this repository uses it. |

Never report completion on a weaker signal than the profile states. For
example, an HTTP `202 Accepted` is not completion unless it is configured as
success.

## Delivery failures

Every reaction uses the graph's one delivery-failure model. A reaction never decides
to retry an input later, skip it or stall on it by itself; it classifies why
`handle` failed and the graph acts on that classification.

**Classify.** Carry a `DeliveryFailure` (from `drasi_contracts`,
re-exported by the SDK) in the error `handle` returns. It crosses the plugin
ABI with the error.

| Class | Meaning | Examples |
|---|---|---|
| `DeliveryFailure::transient(e)` | The same input may be delivered later. | Connection refused, timeouts, HTTP 5xx/408/409/425/429, gRPC `UNAVAILABLE`/`RESOURCE_EXHAUSTED`/`ABORTED`, database deadlocks and lost connections. |
| `DeliveryFailure::transient_after(e, delay)` | As above, not before `delay`. | HTTP `Retry-After`, gRPC `grpc-retry-pushback-ms`. |
| `DeliveryFailure::permanent(e)` | This input can never be delivered. | Other HTTP 4xx, gRPC `INVALID_ARGUMENT` and other non-retryable codes, gRPC `success=false`, a template that fails to render (strictly), a change larger than the request limit, a procedure or cursor rejection. |
| `DeliveryFailure::skipped(e)` | This operation can never be delivered and the delivery reaction, declaring `skip`, has already recorded the skip with its own progress, atomically. | Only delivery reactions (see below). |

An error without a `DeliveryFailure` is transient. Classify by status code,
`tonic::Code`, SQLSTATE or error kind, never by message text. A reaction whose
activation cannot deliver again until it is restarted (for example the bridge
reaction when its link state is lost or conflicts with the receiver's) returns
a terminal `LifecycleError` instead; the graph then fails the node. The host
does the same for a delivery reaction whose delivery was cancelled mid-batch.

**Transient: retried in place.** The graph keeps the input, does not
acknowledge it, and delivers the same input again with bounded exponential
backoff and jitter (200 ms doubling to 30 s), never sooner than a retry-after
hint (honoured up to 10 minutes). It never skips the input and never retries
without a delay. Stop and Pause end the wait at once: the input stays retained
on the node and is delivered after Resume, or released unacknowledged on Stop.
While it retries, the node stays `Running`, its health is `Degraded`, and its
failure is the last error as a `Processing`/`Retryable` failure; both clear
when the input is delivered. Reconciliation does not restart a node that is
retrying in place.

**Permanent: the declared policy.** Every reaction has the same setting,
`onPermanentFailure` (`Field::on_permanent_failure()` publishes it), and
declares the parsed value in its declaration
(`DeclareRequest::unkeyed_reaction(policy)` /
`DeclareRequest::delivery_reaction(guarantee, policy)` /
`ComponentDescription::with_permanent_failure`). Because it is part of the
description the graph captured at construction, a change to it is a `Replace`.

| Value | Behaviour |
|---|---|
| `stall` (default) | The node records a terminal `Processing` failure and delivers nothing more until an operator acts (fix the destination or configuration, then Stop/Start or Retry, or change `onPermanentFailure`). |
| `skip` | The graph logs the input, acknowledges it, counts it in `ObservedComponent::skipped_inputs` and continues with the next input. |

When a multi-input batch fails permanently, the graph delivers those inputs one
at a time, so only the input that can never be delivered is stalled on or
skipped. A network reaction that delivers each change of an input as its own
request uses `drasi_network_common::outcome::InputOutcome`: under `skip` it
still delivers the input's other changes and then reports the input as
permanently failed.

A delivery reaction (the stored-procedure reactions, `http-delivery`,
`grpc-delivery`) settles a skip itself, because the graph cannot advance its
delivery progress (the runner's ledger, or under `atLeastOnce` the destination
cursor alone): under `skip` it records the undeliverable operation with its
destination progress in one atomic step (the stored-procedure reactions write a
dead-letter row in the same transaction that advances the destination cursor;
`http-delivery` and `grpc-delivery` have only the runner's ledger) and returns
`DeliveryFailure::skipped`. The host (the runner, or the proxy for an
at-least-once input) then passes the operation as completed, delivers the
input's other operations, and reports the input as permanently failed
(`DeliveryError::Skipped`), so the graph acknowledges it and counts the skip; a
replay repeats nothing. The host enforces the declaration: a settled skip from
a delivery reaction that declares `stall`, or an unsettled permanent failure of
an operation under `skip` (for example a destination cursor rejection), fails
the node instead. A transactional delivery reaction supports only `stall`.

If the runner's own storage fails a commit (its outcome then unknown), the
runner is fenced and the delivery fails transiently, so the graph keeps the
input and retries it. Before that retry the host reopens the runner from
storage, which reloads the committed ledger and resolves the uncertainty; the
retry resumes at the completed prefix once storage works again, in the same
activation. A delivery cancelled mid-batch still needs a restart.

**One attempt per request.** A reaction makes one delivery attempt for each
request and returns the failure classified; it does not retry a request
itself, because the graph owns retries. A transient failure carries the delay
the destination asked for (`Retry-After`, read with
`drasi_plugin_sdk::contracts::runtime::reconnect::parse_retry_after`). Two
reactions do more: the bridge reaction retries a link failure within its own
`retryBudgetMs` before it reports, and the stored-procedure driver reconnects
once when an idle session it reused was already dead before its transaction
began.

**Idempotency.** Send a stable delivery identity with every remote request:
`x-drasi-delivery-id`, built by `config::delivery_id`. It is made from the
producer's output, its incarnation, its logical sequence and the change
ordinal, so retries and replays carry the same identity and a receiver can
deduplicate. It contains no transport or configuration identity. A delivery
reaction sends the identity the host gives it instead. `http-delivery` sends
the batch's stream key and sequence (`{stream}/{sequence}`); the stream key is
the same for every output generation of a durable query, and the whole batch
identity, generation included, is in the request body. `grpc-delivery` sends
the operation's `DeliveryItem::id`, a hash that includes the producer's output
generation and so changes with it. A template that fails to render never falls
back silently to another body.

**Templates.** A reaction that renders templates uses
`drasi-template-common` ([semantics](../template-common/README.md)),
never its own Handlebars registry: `Templates` for text and
`ParameterTemplate` for parameter-bound SQL, compiled in `initialize` or at
construction, with the shared helper set, strict rendering, no escaping and the
`change_context` of the change. Only routing and the response to a render
failure belong to the reaction.

## Operator output and diagnostics

Write diagnostics and operator-visible output with the `log` facade
(`drasi_plugin_sdk::log`). Loaded as a library, the exported
plugin receives the host's logger through the ABI's logging extension, so the
records reach the host's logger with their level and target; statically
linked, the plugin shares the host's facade. Do not print to stdout or stderr
for diagnostics. A reaction whose output *is* a standard stream (the log reaction's
`stdout`/`stderr` outputs) writes from a dedicated thread so a blocked stream
never blocks the async runtime.

## Server-style reactions

A reaction that serves clients (SSE today; dashboard and MCP when ported) uses the
shared listener `drasi_network_common::server` with the listener
security settings:

- bind `127.0.0.1` by default;
- refuse a non-loopback address without a bearer token unless
  `allowUnauthenticated: true` is set;
- configurable CORS origins (none by default);
- a connection cap, a subscriber cap and a header-read timeout;
- optional TLS and mutual TLS;
- a real pause gate.

## Configuration

As for sources: lowerCamelCase keys at every level, `deny_unknown_fields` on
every nested type, published defaults equal to serde defaults (the schema
takes them from the parser's own default functions, and
`configuration_round_trip` checks them), and secrets marked on each secret
field.

## Management

As for sources. Reaction-specific classification:

- **Pause (in place):** anything read per delivery: templates, routes,
  headers or metadata, credentials sent per request, timeouts, log level, and
  batching bounds (the host reads `batching()` before every collection).
- **Stop (restart):** endpoint, listener address, TLS material, connection
  settings.
- **Replace:** output aliases, a delivery-profile change,
  `onPermanentFailure`, and a change to the bound inputs of a reaction that
  binds them at construction (`Capabilities::binds_inputs`;
  `update_planning::inputs_changed`). A reaction that declares
  `input_binding_updates` receives the current bindings through
  `PluginInputBindings::bind_inputs` instead.
- **Unsupported:** a setting that says where the reaction's destination-side
  state lives (the stored-procedure reactions' `host`, `port`, `database` and
  `progressTable`). Remove the reaction and add a new one.

## Tests

Every reaction built as a plain `PluginReaction` must run the shared
conformance suite from `drasi-plugin-sdk` (feature `test-support`):

```rust
use drasi_plugin_sdk::testing::{ReactionConformance, ReactionProbe};

struct Probe; // builds inputs and observes (or breaks) the destination
#[async_trait::async_trait]
impl ReactionProbe for Probe {
    fn input(&self, sequence: u64) -> anyhow::Result<InputEnvelope> { /* ... */ }
    async fn expect_delivered(&self, configuration: &serde_json::Value, count: usize) -> anyhow::Result<()> { /* ... */ }
    async fn set_available(&self, available: bool) -> anyhow::Result<bool> { /* ... */ }
}

let suite = ReactionConformance::new(&MyFactory, "<component uuid>", inputs)?;
suite.lifecycle(config.clone(), &Probe).await?;           // start, pause, Drain/Abort, restart, dispose
suite.retry_after_failure(config.clone(), &Probe).await?; // a failed input retries without a restart
suite.erase(config.clone()).await?;                       // needs erases_owned_state; erase twice succeeds
suite.dispose_matrix(config.clone()).await?;              // every DisposeReason with Preserve, and Removal with Erase
suite.dispose_after_failed_initialize(bad).await?;        // dispose ends a failed initialization
suite.configuration_round_trip(&[config.clone()])?;       // configuration() == constructed
suite.change_matrix(&config, &cases)?;                    // the change class of each case
suite.apply(current, proposed, &Probe).await?;            // live in-place and restart updates
```

Run the suite on both Tokio flavours, linked and against the built dynamic
library through the Host SDK's `LoadedTarget` with
`ReactionConformance::with_target` (see the source guide; a loaded repeated
Start is acknowledged rather than refused). The suite cannot construct a
delivery reaction: such a reaction runs `change_matrix` and tests its lifecycle
and delivery through the Host or its own harness, as the stored-procedure
reactions do (`storedproc-common`'s `conformance`). Also test the destination
protocol, the security boundaries and the delivery profile's duplicate
behaviour.

## Documentation

As for sources (`README.md`, `DESIGN.md`, `CONFIGURATION.md`). The reaction
`DESIGN.md` also covers:

- input decoding and change projection;
- the delivery profile, with its exact duplicate and loss windows;
- batching;
- retry and delivery-failure classification (which failures are transient
  and which permanent);
- the idempotency key.

The reaction `CONFIGURATION.md` also covers:

- the template reference (context keys, helpers, routing, render-failure
  policy);
- the receiver protocol.
