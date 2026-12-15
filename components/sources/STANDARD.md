# Source standard

This guide states what a production source (`PluginComponent` +
`PluginSource`) must do beyond compiling against the plugin SDK
(`drasi_plugin_abi::ABI_VERSION`). It applies to every crate in this
directory. A source's kind is written `<publisher>.source/<name>`, for example
`drasi.source/http`, and the SDK refuses a kind whose role segment is not
`source`. The HTTP and gRPC sources are the reference
implementations. For the SDK contracts themselves, see the
[plugin SDK guide](../plugin-sdk/README.md).

## Lifecycle hooks

| Hook | Required behaviour |
|---|---|
| `initialize` | Validate instance prerequisites that need no external connection and that `Factory::declare` cannot check from the configuration alone (for example, that a local directory exists). Rules about settings, such as route collisions, belong in `declare`. Start no workers and bind no listeners. |
| `start` | Observe `ctx.cancellation()` and `ctx.deadline()` across every await, including waits for progress readiness. Never use a configuration timeout as the overall start budget. A failed or cancelled start leaves nothing running, and the object can be started again after Stop. |
| `pause` | **Either** gate the source's independent work (no new admission or external reads, in-flight work settled, memory bounded, liveness keepalives maintained) **or** return `lifecycle::unsupported(...)`. Never return `nothing_to_do()` while workers keep producing or admitting. A source with no independent worker, whose output only the host pulls, may succeed, but must say so in its design document. A cancelled or expired Pause must leave the source running as before. |
| `resume` | Reopen exactly what Pause closed. Recover from upstream timeouts that fired while paused by re-establishing from the last committed position. |
| `stop` | `Drain`: finish the in-flight unit (request, frame, transaction) within `ctx.deadline()`, then close gracefully. `Abort`: cancel promptly. On expiry, return a retryable error and keep ownership of unfinished work, so a later Stop completes it. Report an earlier processing failure once, through `next()` or status, not as a Stop failure; a worker panic is already reported by the SDK when it happens (register workers with `workers::own_component_worker` or `workers::spawn_owned_component_worker` inside an operation), so a joined `WorkerCleanupError::Join` is not a Stop failure either. |
| `dispose` | Implement both intents. Under `Erase`, remove exactly the state the component owns (replication slots, journal tables, producer registrations), never borrowed or shared state. Make it idempotent: "already gone" is success, and a retry repeats safely. The Host asks for `Erase` on every deletion, whether or not `erases_owned_state` is declared, and a source that owns nothing completes it as a no-op. Declare `erases_owned_state` when the source owns state outside the Host that `Erase` removes. |

A source with simple independent workers can own them with the SDK's
`ActivationScope` (`drasi_plugin_sdk::lifecycle`), created in `start`:

- Every worker that reads, admits or emits on its own takes a `PauseGate` from
  `scope.gate()` and calls `gate.wait_running().await` at points where it holds
  no open unit of work. `scope.pause(ctx)` returns only once every gate has
  acknowledged; on expiry or cancellation the request is withdrawn and the
  workers keep running.
- An admission path that is not a worker (a request handler) observes
  `scope.pause_requests()` and refuses new work while paused.
- `scope.stop(ctx)` cancels the token, closes the gates and joins the workers
  within the deadline. Unjoined workers stay owned, and the retryable error
  lets a later Stop finish the job. It returns a worker's error or panic as a
  terminal Stop failure, and its workers are not registered with the SDK's
  panic observer, so a source that reports its failures through `next()`, as
  the `stop` row asks, owns its workers with the pieces below instead.

A source whose only work is network admission refuses new input while paused
(for example, HTTP `503`, bridge `Busy`); it needs no worker gate.

No source in this directory uses the scope. The network sources share the
ingress of `drasi-network-common`, which owns the listener and a request gate.
The database sources hold one long-lived connection and own their worker with
`drasi_plugin_sdk::contracts::runtime`:

- `workers::own_component_worker` owns the worker, and
  `workers::own_component_blocking_worker` owns long-lived blocking work such
  as a blocking database client. Both keep the worker's logs attributed to
  the component. In `stop`, `workers::join_owned_worker` joins it and aborts
  it at the timeout; `workers::join_owned_worker_gracefully` never aborts, for
  blocking work or work that must finish draining.
- `workers::StopSignal` carries the stop mode: `start` arms it and hands the
  worker a `StopRequest`. `StopRequest::requested` returns how the component
  asked the worker to stop, and `StopRequest::aborted` waits for an abort,
  including one that follows a drain.
- `pause::PauseControl` and its `PauseGate` gate the worker; the scope uses
  the same two.
- `reconnect::reconnect_loop` reconnects a worker that implements `Reconnect`
  after a transient failure, with jittered backoff inside the configured
  budget (`reconnectBudgetMs`). It acknowledges a Pause while it waits. It
  logs the outage, each attempt and the reconnection, so `Reconnect::report`
  reports status and never logs. A retry loop without a budget, such as an
  accept loop after accept errors, paces itself with `reconnect::Pacing`.

## Declared services

- Declare every Host service once, in `Capabilities::services`
  (`source_progress`, `source_admission`,
  `bootstrap_coordination`, `activation_credentials`). `Factory::create`
  receives every bound service together in `ServiceBindings`; there are no
  per-service create hooks.
- Return the factory-level implementations exactly when declared:
  `Factory::activation_credentials` and `Factory::bootstrap_coordination`. The
  library is refused at load otherwise.
- Only contradictory declarations are refused: admission with a progress
  owner, coordination without source progress. Admission also requires a
  source with a single output.
- Keep resume or deduplication state that is not a replay position (seen IDs,
  TTL schedules, poll times) in the Host's durable component state: declare
  `component_state` and use `ServiceBindings::state` (`get`, `keys`, atomic
  `commit` within the bounds of `component_state`). With durable admission
  the state lives with the admission journal; commit it with the input it
  describes (`HostAdmission::admit_with_state`/`admit_wait_with_state`), so
  state and input never diverge after a crash. Without admission the state
  is kept in the state store the source names with `stateStore` (its `state`
  slot). Restore state at Start. The Host erases it
  on an erasing disposal; Stop and restart keep it. Replay positions belong in
  committed source progress (`source_progress`), not in component state.
- `source_progress` is the source's own port view: the oldest position its
  running subscribers saved, under the source's key, and a reserved floor for
  each output stream in `transport_sequences`. Resume after the confirmed
  position, number changes above the floor, and confirm upstream history only
  up to the view. Never wait for a particular subscriber: a stored view is
  ready at once, and a stopped subscriber does not hold it. A source whose live
  start is a coordinated snapshot's handover waits for `bootstrap_complete`.
- Serve any number of subscribers from one source. Subscribing, stopping or
  unsubscribing one subscriber must never restart, delay or renumber the
  source for the others; the graph gives each subscriber its own pipe and
  saved position, so a source needs no shared mode or per-subscriber state.
- While no running subscriber holds the source's history, the view sets
  `history_unheld`. Keep history beyond the confirmed position only up to the
  source's configured limit, release the oldest beyond it and record the
  loss, so a subscriber that returns behind it takes a new snapshot or fails.
  Never fail writes because of retained history.
  The limit is each source's own: PostgreSQL
  [`stoppedHistoryLimitBytes`](postgres/CONFIGURATION.md) (WAL behind the
  server's WAL end, 1 GiB by default), SQLite
  [`stoppedHistoryLimitBytes`](sqlite/CONFIGURATION.md) (journal bytes, by
  default up to `maxJournalBytes`; a full journal retires its oldest
  transactions), MySQL the server's binlog expiry
  ([`binlog_expire_logs_seconds`](mysql/CONFIGURATION.md)) and SQL Server its
  [CDC cleanup retention](mssql/CONFIGURATION.md).
- A returning subscriber catches up in one of two ways. A coordinator that
  declares `BootstrapCoordination::catch_up` (and `catches_up()`) answers
  `open_catch_up` with a bootstrap provider whose snapshot is the source's own
  changes after the subscriber's position, in the source's order, completing
  with the position it read up to; its `prepare` returns `ResetRequired` when
  that history is gone. A source that declares `ComponentDescription::rereads`
  instead re-reads its live stream from the view's confirmed position whenever
  the view's `reread_generation` increases. It also declares the `reread_check`
  capability and returns a `SourceRereadCheck` from
  `PluginSource::reread_check`: when a subscriber returns, its relay asks
  `can_reread(after)` first, and `false` resets or fails only that subscriber
  at its start, as its recovery policy says. The check runs independently of
  `next`, so it must not wait on the source's processing. It is also asked
  while the source is starting (returning subscribers are served from the start
  of an activation), before the source's live state exists; answer from what
  the source has stored. A subscriber that commits its progress (and does not
  declare it volatile) is refused when its edge to a source that keeps a
  progress view binds (`CatchUpUnavailable`) if it can use neither way: the
  source declares neither, or it declares history only and the subscriber's
  bootstrap lane does not reach a paired bootstrap provider (the subscriber has
  a seed of its own or declines initial state on that edge). Declare whichever
  way the source can serve. A source that takes no snapshot for a new
  subscriber can still catch returning ones up: its coordinator's `open`
  returns `LiveStartProvider`, whose session completes at once with nothing,
  and the offer does not require the bootstrap provider (`required: false`).

## Declared claims and fingerprints

- Publish the kind's four lists (`FactoryMetadata::with_kind_capabilities`)
  and claim, in `Factory::declare`, exactly what the configured instance
  does; test that each variant's claims are admitted and that together they
  make every claim of the lists.
- Outputs published through Host admission carry its identity
  (`DeclareRequest::source_declaration`). A source that resumes from its
  subscribers' committed progress on persistent storage provides `persistence`
  and `restartableOutput` on its outputs and requires `persistence` of that
  progress when it must survive a restart. A source that numbers its changes
  again in every process claims neither, so a persistent subscriber is refused.
- External state named after the component's ID (a replication slot, journal
  tables, markers) requires `stableComponentIds`. DrasiLib derives `secrets`
  from secret references and `persistence` of an `admission` journal, so do
  not claim those. A source that uses a bound identity requires `identity`
  itself.
- Never declare a storage service. The Host states the one it uses of each
  slot it serves a Host service from: `keyValueState` of `state` and of
  `source_progress`, while the slot is bound.
- Declare `startsAfterSubscribers` when the source starts only after its
  subscribers: it requires its paired bootstrap provider's handover, or its
  progress view is on no persistent state store.
- Mark every configuration field with what a change means
  (`Field::change`): `state` (unmarked) when stored state or the data the
  source emits no longer applies, `runtime` when the field is bound at start,
  `live` when the live object applies it in place. The marks give the
  fingerprints, and so the plan of every change; test them from one
  table of fields with `change_matrix`.

## Management

- There is no factory planner: the fingerprints plan every change, and a
  state change recreates the source with its state reset or rebuilt.
- For changes the live source takes, implement `PluginManagement` and declare
  `management: true` with the live boundaries in `update_modes` (`InPlace`,
  `Restart`; `Recreate` is always possible and is not listed). Its `assess`
  may only lower the boundary within the change's class.
- Classify every configuration field by the weakest safe boundary, and take the
  strongest boundary among the changed fields.
  `drasi_plugin_sdk::update_planning::BoundaryPlanner` does this.
  - **Pause (in place):** values read per request or per poll.
  - **Stop (restart):** values bound when the component starts.
  - **Replace:** anything that changes identity, output streams or recovery
    bindings. Leave such fields marked `state`: DrasiLib then recreates the
    source and rebuilds (`Rebootstrap`) or resets (`Reset`) its state. The
    plugin does not choose the data treatment.
- `apply` must check three things before changing anything, and return
  `Refused` (leaving the object unchanged) when any fails:
  - the request's current configuration equals the object's;
  - the plan still matches;
  - the proposed configuration validates.
- An in-place apply requires a completed Pause; a restart apply requires a
  stopped component.
- `configuration()` must return exactly the configuration the object runs with,
  including after an update.

## Configuration

- Keys are lowerCamelCase at every level (`intervalMs`, `tlsCaPem`); database
  plugins name their connection `host`, `port`, `database`, `user`, `password`.
  No snake_case aliases. The conformance kit's `configuration_round_trip`
  checks the published keys (`config::ensure_camel_case`).
- `#[serde(deny_unknown_fields)]` on every configuration struct, including
  nested ones (a struct flattened into its parent relies on the parent's).
  Generate the published schema from the same types or option list
  the parser uses; a bootstrap provider that shares a source's settings
  publishes the source's options (from the shared `*-common` `definition`
  module), never a hand-maintained copy or a name-to-type match.
- Publish `configuration_details` (required): describe every schema field;
  `PluginDefinition::new` refuses an undescribed field. Every published default
  must equal the serde default. A computed default uses `default_description` instead of a literal.
- Mark secrets with `Field::secret()`. The host resolves references at
  any depth, and a secret field accepts only a secret reference. Mark each
  secret field, never a whole nested object.
- `Debug` must never print a secret. Use a redacting wrapper such as
  `drasi_plugin_sdk::contracts::SecretString`.
- Listeners bind loopback by default. A non-loopback listener that admits data
  must require authentication, or an explicit `allowUnauthenticated` opt-in.

## Errors, retries and observability

- Return typed, classified failures (`IngressErrorKind`, `LifecycleError`
  kinds), not bare strings. Keep causes.
- Retry transient upstream failures with bounded backoff, aware of cancellation
  and Stop. Never silently fall back to a different position.
- Log through the `log` facade (`drasi_plugin_sdk::log`). A dynamically
  loaded library receives the Host's logger through the ABI's logging
  extension, so never install a logger or write diagnostics to stderr. Log
  per-request rejections at debug level.
- Never use `unwrap` or `expect` on a path reachable from FFI, except on
  constants that a unit test proves valid.

## Tests

Every source must run the shared conformance suite from
`drasi-plugin-sdk` (feature `test-support`):

```rust
use drasi_plugin_sdk::testing::{Offer, SourceConformance, SourceProbe};

struct Probe; // offers one event through the source's external interface
#[async_trait::async_trait]
impl SourceProbe for Probe {
    async fn offer(&self, configuration: &serde_json::Value) -> anyhow::Result<Offer> { /* ... */ }
}

let suite = SourceConformance::new(&MyFactory, "<component uuid>")?;
suite.lifecycle(config.clone(), &Probe).await?;      // start, restart, pause gating, Drain/Abort, dispose
suite.cancelled_start(config.clone(), &Probe).await?; // a pre-cancelled start reports it; the source starts again after Stop
suite.erase(config.clone()).await?;                   // erase twice succeeds
suite.dispose_matrix(config.clone()).await?;          // every DisposeReason with Preserve, and Removal with Erase
suite.dispose_after_failed_initialize(bad).await?;    // dispose ends a failed initialization
suite.configuration_round_trip(&[config.clone()])?;   // configuration() == constructed; defaults agree
suite.change_matrix(&config, &cases)?;                // every field's change class
suite.apply(current, proposed, &Probe).await?;        // in-place and restart updates on a live source
```

Run the suite on both Tokio flavours. Run the same scenarios against the built
dynamic library through the Host SDK (feature `test-support`):

```rust
use drasi_host_sdk::plugins::conformance::LoadedTarget;

let target = LoadedTarget::load("target/debug/plugins/libmy_source.dylib", "acme.source/my-source")?;
let suite = SourceConformance::with_target(target, "<component uuid>")?;
suite.lifecycle(config.clone(), &Probe).await?;
```

Loaded runs differ from linked runs in one respect: the plugin ABI
acknowledges a repeated, already completed transition (a second Start) instead
of refusing it, so a Host retry after a lost reply is safe. The kit checks that
the component still works afterwards. `apply` needs a linked factory.

Also cover the plugin's real external system (containers), its security
boundaries, and a crash or restart matrix wherever recovery is claimed.

## Documentation

Each source crate contains:

- `README.md`: a short overview linking to the two documents below.
- `DESIGN.md`: purpose and scope; architecture; capture or admission mechanism;
  data mapping (labels, element IDs, type mapping); ordering, checkpoint and
  recovery model; owned versus borrowed state; per-hook lifecycle behaviour;
  management classification; security model; failure model; observability;
  known limitations.
- `CONFIGURATION.md`: every field (type, default, range, required, secret,
  update boundary); examples; request or wire formats; external
  prerequisites (privileges, server settings, versions); credentials; update
  rules; removal and erase behaviour; an operations runbook and
  troubleshooting.
- Crate-level `//!` documentation and doc comments on public items and
  configuration fields.
