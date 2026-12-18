# Source standard

This is the definitive guide to writing a source: a plugin factory whose
components bring changes from an external system into the graph. It applies
to every crate in this directory and to the source half of the multi-role
mock plugin (`components/mock`). It is written for a Rust developer who
already knows Drasi; it states what a source must do, with which SDK items,
at each point of its life, and points at the existing sources that show it.

A source's kind is `<publisher>.source/<name>`, for example
`drasi.source/http`. The plugin SDK refuses a source factory whose kind has
another role segment. Read this guide with the
[developer guide's source chapter](../../lib/docs/developer-guide/README.md#20-write-a-source-plugin),
which builds a small source step by step, the
[plugin SDK guide](../plugin-sdk/README.md) for the SDK contracts, and the
[capability reference](../../docs/reference/capabilities.md) for the claim
vocabulary. The paired bootstrap provider side is the
[bootstrap provider standard](../bootstrap-providers/STANDARD.md). The
reaction, continuous model and service standards refer to this guide for
the rules every graph component shares (management, configuration, errors
and documentation), so those sections are written for any component.

Every rule below is a requirement unless it says *should* (expected
practice: a source that departs from it says why in its `DESIGN.md`) or
*may*. The [checklist](#checklist) at the end repeats every rule in one
line.

## Reference implementations

| Source | Kind | Shows |
|---|---|---|
| [`http`](http) | `drasi.source/http` | A network source with Host admission: listener ingress through `drasi-network-common`, request-level Pause, live updates at Pause and Stop, `SourceConformance` with a probe |
| [`postgres`](postgres) | `drasi.source/postgres-transactions`, `postgres-changes` | A change-capture source: subscriber progress, a worker with `PauseControl`, `StopSignal` and `reconnect_loop`, paired bootstrap coordination with catch-up, owned external state erased on `Erase` and listed for orphan pruning, activation credentials |
| [`sqlite`](sqlite) | `drasi.source/sqlite-*` | The reference pairing of a source and its bootstrap provider (`drasi-bootstrap-provider-sqlite`), a journal that re-reads for returning subscribers (`rereads`, `SourceRereadCheck`), a stopped-history limit |
| [`otel`](otel) | `drasi.source/otel` | Durable component state (`component_state`) committed with admitted input |
| [`mock`](../mock) | `drasi.source/mock` | The minimal pull source: no workers, Pause without a gate, numbering above the sequence floor |

The gRPC, MySQL, SQL Server and counter sources follow the same rules; they
are cited below where they are the clearest example. The bridge source
(`drasi.source/bridge`) is DrasiLib's internal infrastructure, not a plugin,
and this standard does not govern it ([its design](../bridge/DESIGN.md)).

## Crate and packaging

- **Package.** A source crate is `drasi-source-<name>` in
  `components/sources/<name>`. A package named for a role may provide kinds
  of that role only (`drasi_contracts::check_package_role`, checked when the
  plugin is defined and when a host reads the library). A package that also
  provides other roles carries no role in its name (`drasi-mock`).
- **Manifest.** `crate-type = ["lib", "cdylib"]`; a `dynamic-plugin = []`
  feature; `[package.metadata.drasi-plugin]` with `abi-version = "0.1.0"`
  and `name`, the package name without `drasi-` (`name = "source-http"`);
  `rust-version.workspace = true` and `[lints] workspace = true`. The only
  Drasi dependencies are `drasi-plugin-sdk` and the shared `*-common` crates
  (`make check-plugin-dependencies`). No source depends on `drasi-lib`,
  not even as a dev-dependency. Its dev-dependencies are `drasi-plugin-sdk`
  with feature `test-support`, `shared-tests` for container suites, and test
  plugins such as `drasi-identity-provider-test-fixture` (`mssql`). See
  [`http/Cargo.toml`](http/Cargo.toml). `cargo run -p xtask -- list-plugins`
  shows that the build discovers the crate.
- **Crate root.** `lib.rs` starts with `//!` documentation (what the source
  reads, its kinds and factories, and a pointer to `DESIGN.md` and
  `CONFIGURATION.md`), `#![warn(unreachable_pub)]` and the no-panic lint
  block of the root `AGENTS.md`
  (`#![cfg_attr(not(test), warn(clippy::expect_used, clippy::panic, ...))]`).
- **Files.** `lib.rs` holds the kind constants, the factories, `plugin()`
  and the export; `config.rs` the configuration types and their published
  `definition()`; `component.rs` the component; optional `worker.rs`,
  `coordinator.rs` and `management.rs`. A module with children is `foo.rs`
  beside `foo/`, never `foo/mod.rs`, and production code has no `#[path]`.
  Small unit-test sets stay inline in `#[cfg(test)] mod tests { … }`; larger
  ones go in `tests.rs`, `tests/<topic>.rs` or `<module>/tests.rs`; container
  suites go in the crate's `tests/`.
- **Names.** The kind constant is `pub const <NAME>_KIND`, `<NAME>` being
  the kind's name in upper snake case (`HTTP_KIND`, `POSTGRES_CHANGES_KIND`;
  a crate with two kinds of the same name in different roles adds the role,
  `MOCK_SOURCE_KIND`); `PLUGIN_ID` is `env!("CARGO_PKG_NAME")`. The factory
  is named after the kind (`HttpSourceFactory`, `PostgresChangesFactory`),
  the component `<Name>Source` (`HttpSource`, `MySqlSource`), its
  configuration `<Name>SourceConfig` (`PostgresSourceConfig`), and the
  function that publishes the schema `definition()`.
- **Definition.** `pub fn plugin() -> anyhow::Result<PluginDefinition>`
  returns `PluginDefinition::new(PLUGIN_ID, env!("CARGO_PKG_VERSION"),
  factories, vec![GraphChangeCodec::schema()])`, or
  `PluginDefinition::new_with_bootstrap` when the crate also exports
  bootstrap factories (`mock/src/lib.rs`). It is configuration-only: no I/O,
  no workers, no clock. The same function serves static linking
  (`drasi_host_sdk::plugins::PluginLibrary::from_definition`) and the
  dynamic export.
- **Export.** `#[cfg(feature = "dynamic-plugin")]
  drasi_plugin_sdk::export_plugin!(plugin());`, always behind the feature,
  so static builds carry no duplicate C symbols (`http/src/lib.rs`).
- **One system, one mapping.** A source and the bootstrap provider of the
  same system share element-ID generation and type mapping through the
  system's `*-common` crate (`drasi-postgres-common`,
  `drasi-sqlite-common`), never two copies: a difference corrupts query
  state silently.

## What you implement

| Item | Path | Required | Optional |
|---|---|---|---|
| `Factory` | `drasi_plugin_sdk::Factory` | `metadata`, `configuration`, `declare`, `create` | `activation_credentials`, `bootstrap_coordination`, `owned_state_inventory`: present exactly when declared |
| `PluginComponent` | `drasi_plugin_sdk::PluginComponent` | `descriptor`, `configuration`, `initialize`, `start`, `pause`, `resume`, `stop`, `dispose` | `management` (exactly when `Capabilities::management`), `output_readers`, `input_position_policy` |
| `PluginSource` | `drasi_plugin_sdk::PluginSource` | `next` | `source_schema_reader`, `recovery_reader`, `replay_retention`, `reread_check` (exactly when `Capabilities::reread_check`) |
| `PluginManagement` | `drasi_plugin_sdk::PluginManagement` | `assess`, `apply` | — |
| `PluginControlHandler` | `drasi_plugin_sdk::PluginControlHandler` | `on_message`, when `Capabilities::control` | — |
| `SourceSchemaReader` | `drasi_plugin_sdk::contracts::SourceSchemaReader` | `describe_schema`, when the source publishes its data schema | — |
| `SnapshotProvider` | `drasi_plugin_sdk::contracts::SnapshotProvider` | `snapshot`, for each port in `Capabilities::output_snapshots` | — |
| `SourceRereadCheck` | `drasi_plugin_sdk::SourceRereadCheck` | `can_reread`, with `Capabilities::reread_check` | — |
| `ActivationCredentialEndpoint` | `drasi_plugin_sdk::ActivationCredentialEndpoint` | `activation_credential_context`, with `HostServices::activation_credentials` | — |
| `SourceBootstrapCoordination`, `PluginSourceBootstrapCoordinator` | `drasi_plugin_sdk` | `create_bootstrap_coordinator`; `protocol`, `create_source`, `open`, `stop`, with `HostServices::bootstrap_coordination` | `catches_up`, `open_catch_up` |
| `OwnedStateInventory` | `drasi_plugin_sdk::OwnedStateInventory` | `list`, `erase`, with `Capabilities::owned_state_inventory` | — |

`PluginDefinition::new` refuses a library whose factory-level
implementations (`activation_credentials`, `bootstrap_coordination`,
`owned_state_inventory`) differ from what its metadata declares, a
configuration field without a description, and contradictory service
declarations. The other handlers above are checked when the component is
constructed or first used, so test each one you declare.

## What the SDK gives you

| Need | Items |
|---|---|
| Factory metadata | `FactoryMetadata::source(kind, &schema)` (implementation and configuration version `1`, one graph-change port `out`), `with_capabilities`, `with_ports`, `with_record_namespace`, `with_kind_capabilities`, `with_fingerprint_version`; `Capabilities`; `HostServices` |
| Construction | `wire::CreateRequest` (`id`, `configuration`, `scope` with the instance and graph IDs); `ServiceBindings`; `CreatedComponent`; `Component::Source`; `FactoryMetadata::descriptor(id)` |
| Declaration | `wire::DeclareRequest` (`bound`, `bound_persistence`, `unresolved`, and the helpers `declaration`, `volatile_outputs`, `source_declaration`, `progress_source_declaration`); `wire::kind_lists::{volatile_source, untracked_source, progress_source}`; `contracts::{InstanceDeclaration, Claim, Capability, KindCapabilities, ComponentDescription, ConfigurationRefusal}` |
| Configuration | `config::{Schema, Field, ValueType}`, `contracts::ChangeClass`, `contracts::definition::DerivedSetting`, `contracts::SecretString`, `config::ensure_camel_case`, `settings::check` |
| Lifecycle | `lifecycle::{InitializeContext, StartContext, PauseContext, ResumeContext, StopContext, DisposeContext, ApplyContext}`, `OperationScope::run`, `LifecycleError`, `FailureKind`, `nothing_to_do`, `unsupported`, `passive_lifecycle!` |
| Workers | `contracts::runtime::workers` (`own_component_worker`, `own_component_blocking_worker`, `spawn_component_worker`, `join_owned_worker`, `join_owned_worker_gracefully`, `cancel_owned_worker`, `StopSignal`, `StopRequest`, `Shutdown`, `WorkerCompletion`, `WorkerCleanupError`); `contracts::runtime::pause::{PauseControl, PauseGate}` (also `lifecycle::`); `contracts::runtime::reconnect::{reconnect_loop, Reconnect, Reconnection, ReconnectStatus, Pacing, BackoffPolicy}` |
| Output | `contracts::{GraphChangeCodec, OutputEnvelope, PortId, StreamId, ContextEntry}`, `types::models::{SourceChange, Element, ElementMetadata, ElementReference}`, `contracts::telemetry::ExecutionContext`, `contracts::INCARNATION_BLOCK` |
| Host services | `HostAdmission`, `HostSourceProgress` (`reader()` gives a `contracts::SourceProgressView`), `ComponentStateService`, `CredentialService` |
| Failures | `contracts::SourceFailure`, `contracts::is_transport_failure`, `contracts::failure_kind`, `lifecycle::ApplyError` |
| Updates | `update_planning::{BoundaryPlanner, configurations, confirm_update, ensure_plan_boundary, instance_boundary, InstanceBoundary}`, `lifecycle::{Assessment, UpdateBoundary}` |
| Tests | `testing::{SourceConformance, SourceProbe, Offer, TestHost, OptionalService, TestSourceProgress, TestAdmission, host_source_progress, PairedBootstrapConformance, KindDeclarations, claim_sets, change_class, create_source, create_request, contexts, exported_metadata, network}` (feature `test-support`) |

Import each item by its one path: Host services and authoring traits from
the crate root, shared messages from `drasi_plugin_sdk::contracts`, graph
values from `drasi_plugin_sdk::types`. `drasi_plugin_sdk::__host` is the
Host SDK's internal marshalling: production code never uses it.

## Lifecycle

### Order and what the graph does

```text
plugin()                       load: metadata, schema, kind lists validated
declare                        every apply, preview and build: pure
create → initialize            once per object
  start → [pause → (apply in place) → resume]* → stop → (apply at restart)
  start → … → stop             any number of activations
dispose(reason, Preserve | Erase)   after the last successful stop
```

The graph calls `declare` before it commits a change that adds or updates
the source and again before every construction. It constructs with
`create`, calls `initialize` once per object, then runs activations: each
is a `start`, any number of `pause`/`resume` pairs, and a `stop`. Between
activations the object stays initialized. `dispose` ends the object and is
called only after the last activation's `stop` succeeded. A configuration
change is planned from the fingerprints `declare` returns; a live change is
applied through `PluginManagement::apply` inside a completed Pause or after
Stop, and any other change disposes the object and creates a new one. Each
hook gets a context with the operation's identity, deadline
(`ctx.deadline()`) and cancellation token (`ctx.cancellation()`);
`ctx.scope().run(future)` runs work until it completes, the token is
cancelled (`Cancelled`) or the deadline passes (retryable). A hook fails
with a `LifecycleError`, whose `FailureKind` crosses the plugin boundary;
only `transient` and `cancelled` failures are retried on the same object.
An `anyhow::Error` converted with `?` takes the kind `failure_kind` finds in
its chain, and `permanent` otherwise.

### Hook by hook

| Point | The source must | The graph around it | Never |
|---|---|---|---|
| `plugin()` / metadata | Build the definition from constants and the schema. | Validates the identity, ports, schema, kind lists and declared implementations when the library is defined and loaded. | I/O, workers, clock, environment reads. |
| `declare` | Parse the configuration with the parser `create` uses, apply every rule the schema cannot express, refuse with a `ConfigurationRefusal` that names the setting, and return the instance's claims and relations (see [Claims](#claims-relations-and-fingerprints)). | Has checked the configuration against the published schema. Passes secret values as placeholders at `DeclareRequest::unresolved` and the claims of bound resources in `bound`. Fills the fingerprints from the change marks. | I/O, construction, reading a secret's value. |
| `create` | Parse and validate the configuration, build the descriptor (`self.metadata().descriptor(request.id.clone())?`), keep the bound services from `ServiceBindings`, and return `CreatedComponent`. | Binds only services the factory declares. A source whose bootstrap coordinator is bound is built by `PluginSourceBootstrapCoordinator::create_source`, with the same `ServiceBindings`, not by `create`. | I/O, workers, listeners, clock-dependent results. |
| `initialize` | Check instance prerequisites that need no external connection and that `declare` cannot check from configuration alone (the SQLite source refuses a database path whose directory is missing). Most sources have nothing to do (`passive_lifecycle!(initialize)` or `Ok(())` with a doc comment saying why). | Calls it once per object. A failure or cancellation retires the object: only `dispose(InitializationFailure, Preserve)` follows. | Connect, bind, spawn, wait for the graph. |
| `start` | Refuse a Start while an activation is running or awaiting Stop. Take the output incarnation (`ctx.output_incarnation(&PortId::output())`) and number above `ctx.output_sequence_floors()` (see [Output](#output)). Take activation credentials with `ctx.take_credentials()`. Open connections, wait for progress readiness, bind listeners and spawn workers, all inside `ctx.scope().run(...)` so cancellation and the deadline bound every await. Keep a "cleanup required" guard from the first side effect until a successful Stop (`PostgresSource::start_activation`): after a failed or cancelled Start, Stop leaves nothing running and the object starts again. | Calls Stop after a failed or cancelled Start before it retries or disposes. Holds a fresh source's live delivery until its first bootstrap boundary (`ctx.fresh_start()`). | Use a configuration timeout as the overall Start budget; persist credentials; return before every worker the activation needs is registered. |
| `pause` | Gate every independent worker and admission path, wait until each acknowledges, and return; or return `lifecycle::unsupported(...)`. A source with no worker, whose output the graph pulls through `next`, succeeds and says so in `DESIGN.md` (`MockSource::pause`). Pause of a source that is not running succeeds. | Stops calling `next` and lets the call in flight settle. On a failed or cancelled Pause, treats the source as running. | Return success while a worker still reads, admits or emits; leave the source half-paused after expiry or cancellation. |
| `resume` | Reopen exactly what Pause closed (`PauseControl::resume`). Recover from upstream timeouts that fired while paused by reopening at the last committed position. | Resumes calling `next`. | Re-read from an earlier position than the one Pause held. |
| `next` | Return the next `OutputEnvelope` when one is ready; wait without busy-looping when none is. Return an error for a processing failure (a failed worker, a lost connection after its reconnect budget), classified (see [Errors](#errors-retries-and-observability)). Return `Ok(None)` only when the output is permanently exhausted (the counter source after `count` changes). | Calls it only while running and not paused, and drops the call in flight whenever the source quiesces: at a graph change that rewires it, at Stop and at shutdown. With a bound admission channel, never calls it: the source publishes through `HostAdmission`. | Hold state outside the future that a drop would corrupt: take an event, and advance the source's position, only in the step that returns it, as a channel receive does (the Host test [`source_quiesce`](../host-sdk/tests/source_quiesce.rs)); return `None` for "idle" or "stopped". |
| `stop` | `StopMode::Drain`: finish the unit in flight (request, frame, transaction, page), then close gracefully, within `ctx.deadline()`. `StopMode::Abort`: cancel promptly. On expiry, return a retryable error and keep ownership of what is still running, so a later Stop finishes it. Release the activation's credentials. Stop of a source that never started, or is already stopped, succeeds. | Retries a retryable Stop. Disposes only after Stop succeeded. | Report an earlier processing failure again (it was reported once, through `next`, `HostAdmission::report_failure` or status); report a worker panic the SDK already reported; drop a handle before its join completed. |
| `dispose` | Implement both intents. `Preserve`: release in-memory resources. `Erase`: remove exactly the external state this component owns (replication slots, journal tables, barrier markers), never borrowed or shared state, inside `ctx.scope().run(...)`; connect with `ctx.credentials()` when the factory declares activation credentials, because the object may never have started in this process. "Already gone" is success, and a retry repeats safely. A source that owns nothing completes `Erase` as a no-op. | Requests `Erase` on every deletion and on the replacement of a reset, whether or not `erases_owned_state` is declared, and keeps the Host services open while it runs. Erases the component state and the admission journal it keeps for the source itself. Retries a failed Dispose with the same reason and intent. | Erase under `Preserve`; erase state another component or another graph owns; fail an erase because the state is already gone. |
| `assess` / `apply` | See [Management](#management). | Plans the change from the fingerprints; calls `apply` inside a completed Pause or after Stop. | Change anything in `assess`. |

### Owned state

Declare `Capabilities::erases_owned_state` when the kind's components can own
state outside the Host that an erasing Dispose removes: the PostgreSQL
sources for managed replication slots, the SQL Server source for its
optional barrier markers. A kind that never owns such state declares nothing
and still completes `Erase` as a no-op (the mock and MySQL sources).
A kind whose owned state is named after the component's ID may also offer
it to orphan pruning: declare `owned_state_inventory` (it requires
`erases_owned_state`) and implement `Factory::owned_state_inventory`. Its
`list` reaches the external system with a live component's settings and
never returns a live owner's state; its `erase` reuses the erasing Dispose
code (`postgres/src/lib.rs`: `orphaned_slots`, `list_slots`,
`erase_slots`).

### Workers, pausing and reconnecting

A source owns every task it starts. The graph already owns the task that
calls the hooks and `next`; add a worker only for work with its own
lifetime, such as a replication stream, a poll loop or a listener.

- **Register.** Spawn each long-lived worker with
  `workers::own_component_worker(&mut self.worker, future)` (or
  `own_component_blocking_worker` for a blocking client) inside the
  operation that starts it, usually `start`. Registration refuses an
  occupied slot, keeps the worker's logs attributed to the component, and
  reports a worker panic to the graph when it happens: the component fails
  with a retryable processing failure. `spawn_component_worker` does the
  same without the slot check, for a source that keeps its handles in its
  own activation state. A worker spawned with plain
  `tokio::spawn` is seen only when joined, and logs without the component.
  Short blocking calls that the hook awaits at once may use
  `tokio::task::spawn_blocking` (the SQLite source's journal reads).
- **Signal.** Give the worker a `StopRequest` from a `workers::StopSignal`
  armed in `start` (`self.shutdown.arm()`), and send the stop mode from
  `stop` (`self.shutdown.stop(ctx.mode())`). The worker waits on
  `StopRequest::requested()` in its `select!` and drains for
  `Shutdown::Drain`; `StopRequest::aborted()` also resolves for an abort that
  follows a drain.
- **Join.** In `stop`, join with `join_owned_worker` (aborts at the
  timeout and joins the abort), `join_owned_worker_gracefully` (never
  aborts: for a server draining its connections or a worker awaiting
  blocking I/O) or `cancel_owned_worker` (for `Abort`). The slot keeps the
  handle until a join completes. Treat the results as
  `PostgresSource::stop_activation` does:
  `WorkerCompletion::Completed(Err(_))` was already reported, so log it at
  debug and succeed; `WorkerCleanupError::Join` with a panic was reported by
  the SDK, so log it at debug and succeed; `WorkerCleanupError::TimedOut`
  becomes a retryable Stop failure. In `next`, when the worker's channel
  closes, join it and return its error, or a retryable error for a panic
  (`PostgresSource::next`).
- **Pause.** Keep one `pause::PauseControl` per source and give every
  worker that reads, admits or emits on its own a `PauseGate`
  (`PauseControl::gate`; not `Clone`, one per worker). The worker calls
  `gate.wait_running().await` wherever it holds no open unit of work, and
  uses `gate.pause_requested()` in `select!` around long waits so it can
  reach that boundary; `wait_running` returns `false` once the control
  closes, and the worker exits. `pause` returns
  `self.pause.pause(ctx.deadline(), ctx.cancellation()).await`: it returns
  once every gate acknowledged, and on expiry (retryable) or cancellation
  the request is withdrawn and the workers keep running; `resume` calls
  `self.pause.resume()`. A request handler that admits work without being
  a worker watches `PauseControl::requests()` and refuses new work while a
  Pause is requested (HTTP `503` with `Retry-After`); the
  shared listener ingress in `drasi-network-common` does this for the HTTP,
  gRPC and OTel sources. Liveness traffic continues while paused (standby
  feedback in `postgres/src/worker.rs`).
- **Reconnect.** A worker that loses its connection implements
  `reconnect::Reconnect` and calls `reconnect_loop(worker, error,
  Reconnection { database, budget, reopen_timeout, deliberate })` with the
  configured `reconnectBudgetMs`. The loop retries a transient failure with
  jittered backoff inside the budget, acknowledges a Pause while it waits,
  reopens at the worker's cursor, and logs the outage, each attempt and the
  reconnection; `Reconnect::report` only reports status, never logs. An
  unbounded retry loop (an accept loop after accept errors) paces itself
  with `reconnect::Pacing` (`network-common/src/server.rs`).
- **`ActivationScope`** (`drasi_plugin_sdk::lifecycle`) follows the same
  rules for the workers it spawns: `spawn` keeps the component's telemetry
  scope and reports a panic, or an error a worker returns before Stop
  begins, when it happens, and `stop` logs those at debug and succeeds,
  failing only for an error returned while stopping or a worker still
  running at the deadline. No source uses it.

## Output

- **Envelopes.** Encode each change with
  `GraphChangeCodec::encode_change(change, stream, sequence, timestamp)` (or
  `encode_changes` for an ordered batch) and return an `OutputEnvelope` on
  the declared port. The stream is the source's derived `stream` setting.
  Whole-transaction sources declare their own port schema with
  `FactoryMetadata::with_ports` (`PostgresTransactionsSource::ports`).
- **Element identity.** Elements are `ElementReference::new(source_id,
  key)`, where `source_id` is the namespace the port declares: the
  component's ID for `RecordNamespace::ComponentId` (every database source,
  HTTP, OTel, counter, mock), or the namespace each record arrives with for
  `RecordNamespace::FromInput` (gRPC). Declare it on every output
  with `FactoryMetadata::with_record_namespace`; a definition fills an
  `x-drasi-ref: namespace` position only from that declaration. Keys are
  stable for the same upstream row or object, so an update and a delete
  reach the element the insert created.
- **Time.** `effective_from` is the change's source time in milliseconds
  when the system provides one; otherwise say in `DESIGN.md` what the source
  uses instead.
- **Numbering.** The transport sequence on each port increases. A source
  that numbers again in every object starts above
  `ctx.output_sequence_floors()` for its port, so a recreated source
  continues the numbering the port carried in this process
  (`MockSource::start`); the graph refuses an output at or below the floor.
  A source that marks its outputs with a producer identity takes the
  incarnation the graph assigned (`ctx.output_incarnation(&port)`) and never
  chooses one; a new numbering within one object uses the following
  incarnations of the reserved block, at most `INCARNATION_BLOCK` of them.
  The shared ingress takes the incarnation for the
  network sources (`SourceRuntime::assign_incarnation`).
- **Trace context.** Set `OutputEnvelope::execution_context` from the
  incoming request (`ExecutionContext::from_w3c_headers`) or, inside a
  worker, `ExecutionContext::current()`; otherwise leave it at its default.
- **Data schema.** A source that can describe its labels and properties
  returns a `SourceSchemaReader` from `source_schema_reader` (the mock's
  `FixedSchema`, HTTP's `WebhookSchemaReader`, the PostgreSQL publication
  reader). Obtaining it performs no I/O and takes no lock the source holds
  while processing; `describe_schema` reads independently of `next`.
- **Starting state.** A source that can give a new subscriber its current
  contents lists the port in `Capabilities::output_snapshots`, returns a
  `SnapshotProvider` from `output_readers` (fixed at construction; no I/O to
  obtain it), and claims `startingState` on that output.

## Host services

Declare each Host service the source uses once, in
`Capabilities::services` (`HostServices`). `Factory::create` receives every
bound service together in `ServiceBindings`. Only contradictory
declarations are refused: `source_admission` together with
`source_progress`, `bootstrap_coordination` without `source_progress`,
`bootstrap_coordination` together with `component_state`,
and admission on a source with more than one output.

| Service | Field in `ServiceBindings` | Use |
|---|---|---|
| `source_admission` | `admission: Option<HostAdmission>` | The source hands client input to the graph through the Host's QoS channel, with producer sessions, sequences and receipts (`admit`, `admit_wait`, `register_producer`, `admission_receipt`). With a bound channel the graph does not call `next`, and a durable channel gives the output a durable identity. Report a fatal listener or worker failure once with `HostAdmission::report_failure`. The shared ingress (`drasi_network_common::ingress::source_capabilities`) declares it for HTTP, gRPC and OTel. |
| `source_progress` | `source_progress: Option<HostSourceProgress>` | The source resumes from its subscribers' committed progress (see [Progress](#progress-history-and-catch-up)). `reader()` gives the `SourceProgressView` the source keeps and returns from `PluginSource::recovery_reader`. |
| `bootstrap_coordination` | — | The Host creates the source's coordinator from `Factory::bootstrap_coordination` for paired bootstrap providers; requires `source_progress`, and cannot be combined with `component_state`. The coordinator's `create_source` receives the other bound services in `ServiceBindings`, as `Factory::create` would. |
| `component_state` | `state: Option<ComponentStateService>` | Resume or deduplication state that is not a replay position: seen IDs, TTL schedules, poll times. `get`, `keys`, and an atomic `commit` within the bounds of `drasi_contracts::component::state`. With durable admission, commit it with the input it describes (`HostAdmission::admit_with_state`, `admit_wait_with_state`) so state and input never diverge after a crash; without admission it lives in the state store the component names with `stateStore`. Restore it at Start. Stop and restart keep it; the Host erases it on an erasing disposal (`otel/src/engine.rs`). |
| `activation_credentials` | — (in `StartContext` and `DisposeContext`) | Credentials from a bound identity resource at each Start and each erasing Dispose. Implement `Factory::activation_credentials`, whose `activation_credential_context` names the endpoint from configuration alone (`ActivationCredentialContext::new(host, port)`), and accept a configuration without literal credentials. Take them with `ctx.take_credentials()`; never persist them or copy them into configuration. |
| `credentials` | `credentials: Option<CredentialService>` | Credentials on request, with a bounded context, during an activation: how a long-running source renews expiring activation credentials. Ask again before a token's `expires_at_ms`, and for credentials of unknown expiry at each new connection, with the endpoint properties of the activation request (`hostname`, `port`). A retryable `CredentialError` (busy, unavailable) is a transient failure of the connection, and the others fail as authentication failures. `mssql/src/credentials.rs` (`ActivationIdentity`, `RenewingConnector`) shows the renewal, shared with the source's paired providers. A coordinated source receives the service through `PluginSourceBootstrapCoordinator::create_source`. |

Replay positions belong in committed source progress, never in component
state. A service the configuration does not need may be left unbound; a
source that needs it refuses construction without it, with an error that
says which binding is missing (`postgres/src/lib.rs` `create`).

A source that owns a replay journal may keep non-position metadata in that
journal only when correctness requires it to commit atomically with the
journal records it describes: for example, handled delivery IDs, owed reads
and retention indexes. Other non-position state still uses `component_state`.
Document the atomicity requirement, durability and ownership; isolate the
journal by instance, graph and component, and erase only its owner's state.
Test crash-atomic writes, restart and erasing disposal. This exception does
not move subscribers' committed replay positions out of source progress.

## Progress, history and catch-up

These rules apply to a source that keeps a progress view (`source_progress`).

- **The view.** `SourceProgressView` is the source's own port view: under
  the source's key (`SourceProgressKey::Source(id)`), the oldest position its
  running subscribers committed, and in `transport_sequences` a reserved
  floor for each output stream. Resume after the confirmed position, number
  changes above the floor, and confirm upstream history (slot feedback,
  binlog purge, journal pruning) only up to the view. Wait for readiness
  with `SourceProgressView::wait_for` inside the Start budget: a stored view
  is ready at once and a stopped subscriber does not hold it. A source whose
  live start is a coordinated snapshot's handover also waits for
  `bootstrap_complete` (`PostgresSource::open`).
- **Many subscribers.** One source serves any number of subscribers. The
  graph gives each its own pipe and saved position, so subscribing,
  stopping or unsubscribing one never restarts, delays or renumbers the
  source for the others, and the source keeps no per-subscriber state.
- **History while nobody holds it.** While no running subscriber holds the
  source's history, the view sets `history_unheld`. Keep history beyond the
  confirmed position only up to the source's configured limit, release the
  oldest beyond it and record the loss, so a subscriber that returns behind
  it takes a new snapshot or fails. Never fail upstream writes because of
  retained history. The limit is a setting of the source
  (`stoppedHistoryLimitBytes` of the [PostgreSQL](postgres/CONFIGURATION.md)
  and [SQLite](sqlite/CONFIGURATION.md) sources) or, where the upstream
  system discards history itself, that system's retention (the
  [MySQL](mysql/CONFIGURATION.md) binlog expiry, the
  [SQL Server](mssql/CONFIGURATION.md) CDC cleanup retention).
- **Returning subscribers.** A subscriber that commits its progress (and
  does not declare it volatile) is refused when its edge to a source with a
  progress view binds (`CatchUpUnavailable`) unless the source offers one of
  two ways to catch it up, so declare whichever the source can serve:
  - *Catch-up by the paired bootstrap provider.* The source's coordination
    offer sets `BootstrapCoordination::catch_up`; the coordinator returns
    `true` from `catches_up()` and implements `open_catch_up`, whose
    bootstrap provider's snapshot is the source's own changes after the
    subscriber's position, in the source's order, completing with the
    position it read up to, and whose `prepare` returns `ResetRequired` when
    that history is gone. It reads on a separate session or lane, so the
    live stream is not delayed (`postgres/src/bootstrap/catch_up.rs`,
    `mysql/src/coordinator.rs`, `sqlite/src/coordinator.rs`). It applies
    only when the subscriber's bootstrap lane reaches the paired provider.
  - *Re-reading the live stream.* The declaration sets
    `ComponentDescription::rereads` (`with_rereads()`), and the source
    re-reads from the view's confirmed position whenever
    `reread_generation` increases. It also declares
    `Capabilities::reread_check` and returns a `SourceRereadCheck` from
    `reread_check`: before the graph moves the view back for a returning
    subscriber, it asks `can_reread(after)`, and `false` resets or fails
    only that subscriber at its start. The check runs independently of
    `next` and of lifecycle operations, also while the source is still
    starting, so it answers from what the source has stored and never waits
    on processing (`sqlite/src/component.rs`).
  A source that takes no snapshot for a new subscriber can still catch
  returning ones up: its coordinator's `open` returns `LiveStartProvider`,
  whose session completes at once with nothing, and the offer does not
  require the bootstrap provider (`required: false`).
- **Retention and policy.** `replay_retention` returns the durability of the
  retention at the source boundary paired with the progress owner's ID, only
  when the source does retain replayable history (`PostgresSource::
  replay_retention`). `input_position_policy` returns the source's stable
  cursor semantics when it has one (the PostgreSQL row-change source).

## Claims, relations and fingerprints

- **Kind lists.** Publish the kind's four lists with
  `FactoryMetadata::with_kind_capabilities` (`may_provide`, `may_require`,
  `always_provides`, `always_requires`). Use `wire::kind_lists` where they
  fit: `volatile_source()` for a source whose output carries a volatile
  identity unless admission gives it a durable one (HTTP, gRPC, OTel),
  `progress_source(slot)` for one that resumes from progress. A claim outside
  the lists is a plugin defect: the lists are validated when the library
  loads and each declaration when it is made (`checked_declaration`).
- **Claims.** `declare` claims exactly what the configured instance does.
  - Outputs published through Host admission carry its identity: wrap the
    unadmitted declaration in `DeclareRequest::source_declaration(...)`
    (durable identity, `replay` and `persistence` on a persistent channel;
    volatile on a volatile one). Without admission, a source that numbers
    its changes again in every object provides a volatile output identity
    (`volatile_outputs()`) or nothing at all (`declaration()`, the counter
    and mock), so a subscriber that needs restart-stable input is refused.
  - A source that resumes from its subscribers' committed progress on
    persistent storage starts from
    `progress_source_declaration(slot, true)`, which provides `persistence`
    and requires `persistence` of the progress slot, and adds
    `restartableOutput` on its outputs (`postgres/src/lib.rs`
    `declaration`).
  - External state named after the component's ID (a replication slot,
    journal tables, markers) requires `stableComponentIds`. A source that
    uses a bound identity requires `identity`. A source that serves an
    output snapshot provides `startingState` on that output.
  - DrasiLib derives `secrets` from secret references and `persistence` of
    an `admission` journal, and the Host adds the storage service it uses of
    each slot it serves a Host service from (`keyValueState` of `state` and
    of `source_progress`); never declare these yourself.
  Test that each configuration variant's claims are admitted and that
  together they reach every claim of the lists (`testing::KindDeclarations`,
  `testing::claim_sets`).
- **Relations.** Add relational facts to the declaration's
  `ComponentDescription` (`InstanceDeclaration::with_relations`): the
  coordination offer of a paired source (`with_coordination`, with
  `required` when the source admits no live data before its coordinated
  snapshot), `with_element_identity` when the paired bootstrap provider must
  produce the same element identities, `with_rereads`, and
  `with_starts_after_subscribers` when the source starts only after its
  subscribers: it requires its paired provider's handover, or its progress
  view is on no persistent state store.
- **Refusals.** A rule about one setting refuses with
  `ConfigurationRefusal::ensure(condition, setting, reason)` or
  `ConfigurationRefusal::at`, so a definition is refused at
  `<section>.<name>.config.<setting>`. A rule about a secret setting names
  it, because only a refusal named at a placeholder is ignored. Rules that
  depend on bound resources read `DeclareRequest::bound` (the HTTP source's
  exposure rules depend on whether admission is bound,
  `HttpSourceFactory::check`).
- **Fingerprints.** Mark every configuration field with what a change
  means (`Field::change`): `state` (unmarked) when stored state, positions
  or the data the source emits no longer apply; `runtime` when the field is
  bound at Start, so the source is built again and keeps its state; `live`
  when the live object applies it in place. The SDK computes the
  fingerprints from the marks; derived settings and secrets never enter
  them. Raise `with_fingerprint_version` when the meaning of the
  configuration changes; a new version counts as a state change. The marks
  plan every change, so test them from one table of fields with
  `SourceConformance::change_matrix`.

## Configuration

These rules apply to every component's configuration.

- **Keys.** lowerCamelCase at every level (`intervalMs`, `tlsCaPem`), with
  `#[serde(rename_all = "camelCase")]`; no snake_case aliases. Database
  sources name their connection `host`, `port`, `database`, `user` and
  `password`. `SourceConformance::configuration_round_trip` checks the
  published keys with `config::ensure_camel_case`.
- **Strict parsing.** `#[serde(deny_unknown_fields)]` on every
  configuration struct, nested ones included; a struct flattened into its
  parent relies on the parent's. `create` and `declare` call the same
  parser.
- **One schema.** `Factory::configuration` returns a `config::Schema` of
  `config::Field`s generated from the same types or option list the parser
  uses, and `metadata` publishes the same schema. A bootstrap provider that
  shares a source's settings publishes the source's options from the shared
  `*-common` `definition` module, never a hand-kept copy or a name list.
- **Descriptions and defaults.** Describe every field
  (`Field::new(name, type, required, description)`); `PluginDefinition::new`
  refuses an undescribed one. Every published default (`Field::default`)
  equals the serde default; a computed default uses `default_description`
  instead of a literal. Publish ranges and allowed values
  (`minimum`, `maximum`, `allowed`) for every bounded field, and refuse
  values outside them in the parser too.
- **Derived settings.** Settings DrasiLib fills from the graph are marked
  `Field::derived(DerivedSetting::…)`: a single-output source's `stream` is
  `DerivedSetting::Stream`. An author never writes them, they never enter a
  fingerprint, and `configuration()` still returns them.
- **Secrets.** Mark each secret field `Field::secret()`, never a whole
  nested object; a secret field accepts only a secret reference, which the
  Host resolves at any depth, and publishes no default. `Debug` never prints
  a secret: hold it in `contracts::SecretString` or a redacting wrapper.
- **Exposure.** Listeners bind loopback by default. A non-loopback listener
  that admits data requires authentication, or the explicit
  `allowUnauthenticated: true` opt-in, refused in `declare`
  (`drasi_network_common::config`, `HttpSourceConfig::validate_exposure`).
- **Exposed configuration.** `PluginComponent::configuration()` returns
  exactly the configuration the object runs with, including after an
  update; omitted fields may appear with their published defaults. The Host
  validates it against the schema and rebuilds the component from it.
- **Settings structs.** A source may keep generated settings structs for
  DrasiLib's builder in `src/settings.rs`, kept current by one test calling
  `drasi_plugin_sdk::settings::check(&plugin()?, path)` (the counter and
  HTTP sources). The file is generated; never edit it by hand.

## Management

These rules apply to every component that applies changes to a live object.

- The fingerprints plan every change: a `state` change recreates the
  component with its state rebuilt (`Rebootstrap`) or reset (`Reset`), a
  `runtime` change recreates it with its state kept, and a change of `live`
  fields only can be applied to the live object. The component never
  chooses the data treatment.
- A component that applies changes live implements `PluginManagement`,
  returns it from `PluginComponent::management`, and declares
  `management: true` with the live boundaries in `update_modes`
  (`ComponentUpdateMode::InPlace` for Pause, `Restart` for Stop; `Recreate`
  is always possible and is not listed). Without live updates, declare
  neither.
- `assess` is pure and has no side effects. It classifies every changed
  field by the weakest safe boundary and returns the strongest among the
  changed fields: `UpdateBoundary::Pause` for values read per request or per
  poll, `Stop` for values bound at Start, `Replace` for anything that
  changes identity, output streams or recovery bindings.
  `update_planning::BoundaryPlanner` does the bookkeeping
  (`HttpSource`'s `plan`). Its answer may only lower the boundary the
  fingerprints give, never raise it, so a field classified `Replace` stays
  marked `state`. It may use live facts (PostgreSQL takes a `startLsn`
  change at Stop only while no cursor is committed,
  `postgres/src/management.rs`). A change the live object cannot take
  returns `Assessment::unsupported(reason)`, and the fingerprints' plan
  applies. A failure is an error, never an implicit Replace.
- `apply` checks before it changes anything, and returns
  `ApplyError::Refused` (leaving the object unchanged) when any check fails:
  the request's current configuration equals the object's, the plan still
  matches a fresh assessment (`update_planning::confirm_update`), the
  proposed configuration validates, and the boundary holds: an in-place
  update needs a completed Pause or a stopped component, a restart update a
  stopped component (`update_planning::instance_boundary`). `Failed` is for
  an attempt that ran and left the object unchanged; `Damaged` for one that
  left it unable to continue. An interrupted `apply` is not retried on the
  same object.
- After a successful `apply`, `configuration()` returns the proposed
  configuration.

## Errors, retries and observability

These rules apply to every component.

- **Classified failures.** Return typed failures whose kind the graph can
  read, and keep their causes (`anyhow::Context`, never a formatted string
  in place of the error). Use `LifecycleError::retryable`, `terminal`,
  `cancelled` and `lifecycle::unsupported` in hooks, `SourceFailure`
  (`SchemaChanged` and `PositionUnavailable` need a reset; `Unsupported`;
  `StateInUse`) for upstream conditions, and the shared kinds of the
  `*-common` crates (`drasi_network_common::ingress::IngressErrorKind` for
  request refusals).
- **Report once.** A processing failure reaches the graph once: through
  `next`, through `HostAdmission::report_failure` for an admission source,
  or as status. Stop and Dispose never repeat it.
- **Retries.** Retry transient upstream failures with bounded, jittered
  backoff that observes cancellation and Stop (`reconnect_loop`,
  `BackoffPolicy`, `Pacing`). Never fall back silently to a different
  position; a position the system no longer has is `PositionUnavailable`.
- **No panics.** No `unwrap`, `expect`, `panic!`, `unreachable!` or indexing
  that can fail on a path reachable from the plugin boundary. An `expect`
  that guards a true invariant needs an item-level
  `#[allow(clippy::expect_used)]` and an `// INVARIANT:` comment; a constant
  such as `NonZeroUsize::new(N)` is evaluated in `const { … }`. Every
  `unsafe` block starts with `// SAFETY:`. Poisoned locks go through
  `contracts::sync` (`lock_checked`, `read_checked`, `write_checked`; the
  `*_recover` forms only where the guarded data stays consistent).
- **Logging.** Log through the `log` facade (`drasi_plugin_sdk::log` or the
  `log` crate). A loaded library receives the Host's logger through the
  logging extension, so never install a logger or write to stderr. Log once,
  at the layer that decides: a shared helper that retries logs its attempts
  and outcome. Records from hooks and owned workers carry the component
  through its telemetry scope, so their text does not repeat the component
  ID; a record made outside the scope (a request task, a `Drop`) names the
  component. Levels: `error` when the component failed and needs action,
  `warn` when it is degraded and continuing, `info` for lifecycle
  transitions, `debug` for a fact already reported and for per-request
  refusals.
- **Telemetry.** Spans and metrics use `drasi_plugin_sdk::telemetry`; a
  loaded library forwards them to the Host.

## Tests

### Conformance kit

Every source runs `drasi_plugin_sdk::testing::SourceConformance` (feature
`test-support`) on both Tokio flavours (`#[tokio::test(flavor =
"current_thread")]` and `flavor = "multi_thread"`).

- **Construction.** `SourceConformance::new(&factory, id)` runs against a
  linked factory; `with_target(target, id)` runs against any
  `ConformanceTarget`, such as a loaded library. `with_host(TestHost)`
  binds the Host services from a `TestHost` the test configured, `host()`
  returns it, and `id()` returns the source's component ID.
- **Host services.** The kit constructs as a Host does: in a graph scope
  (`testing::host::scope()`: instance `conformance-instance`, graph
  `conformance-graph`, generation 1), with exactly the Host services the
  factory declares bound to test doubles (`testing::TestHost`), and through
  the source's bootstrap coordinator when it declares coordination. The
  doubles serve the services' own tables:
  - Source progress comes from a `SourceProgressView`. By default it is the
    source's own `TestSourceProgress::port_view`, which is ready, admitting,
    recovered, bootstrap-complete and persistent.
    `TestHost::with_progress(view)` binds a view the test keeps, and
    `testing::host_source_progress(view)` gives the `HostSourceProgress`
    itself.
  - Admission is a `TestAdmission` that records what it admits
    (`admitted()`, `failures()`). Its component state is shared with the
    `TestComponentState` (`TestHost::component_state()`).
  - On-demand and activation credentials are `TestHost::with_credentials`,
    by default `UsernamePassword` `conformance`/`conformance-secret`
    (`TestHost::credentials()`). To test a renewal against an identity
    provider, bind `testing::identity_credential_service(provider)` as
    `ServiceBindings::credentials` (`mssql/src/component/tests/credentials.rs`,
    with the test identity provider).
  - The coordinator is stopped after the source is disposed.

  `TestHost::without(OptionalService::…)` leaves unbound a service a
  definition may omit: admission without an admission journal, component
  state, credentials, or coordination without a paired provider.
- **Construction checks.** Every construction checks the following:
  - `activation_credentials()` and `bootstrap_coordination()` are present
    exactly when declared, and `activation_credential_context` names the
    endpoint from the configuration alone.
  - The source returns exactly the declared handlers: the control
    handler, management, the input-binding handler and the reread check.
  - With bound progress, `recovery_reader` returns that progress, and
    without it, none.
  - `configuration()` passes the published schema.
- **Scenarios.** Run every scenario that applies. Where one cannot apply,
  the test says why in one comment (`counter/src/tests.rs`: an
  `initialize` that cannot fail).

  | Scenario | Checks | Needs |
  |---|---|---|
  | `change_matrix(&base, &cases)` | the change class the fingerprints give each field (`None` expects a refusal) | only `declare`: every source |
  | `configuration_round_trip(&[...])` | `configuration()` equals the constructed configuration with defaults, round-trips through `create`, published keys are camelCase, defaults agree; the factory publishes configuration details | construction |
  | `dispose_matrix(config)` | every `DisposeReason` with each intent the Host requests (`DISPOSE_MATRIX`: `Preserve` for all, `Erase` for `Removal` and `Replacement`) | a Start that succeeds |
  | `erase(config)` | an erasing disposal succeeds twice | a Start that succeeds |
  | `dispose_after_failed_initialize(bad)` | a failed Initialize is classified and the object disposes | a configuration whose Initialize fails |
  | `lifecycle(config, &probe)` | Stop before Start, Start, a repeated Start refused, an accepted offer reaches the output, Pause (or `unsupported`), Drain and Abort, restart, dispose. An offer while paused or stopped is refused, or reaches the output after Resume or the restart (a change feed written while the source is paused, a pull source); with admission bound it is refused and nothing is admitted within `SETTLE` (300 ms) | a `SourceProbe` that offers one event through the source's external interface |
  | `cancelled_start(config, &probe)` | a pre-cancelled Start reports `Cancelled`, leaves nothing running, and the object starts after Stop | a probe |
  | `apply(current, proposed, &probe)` | an update applied at its assessed boundary on a running source, the exposed configuration, an offer afterwards; refused when the source exports no management, the update is unsupported or its boundary is `Replace` | `management`, a probe, a linked factory |

  The output is `next` when no admission is bound, and the bound
  `TestAdmission` otherwise. Each step is bounded by `STEP_TIMEOUT` (10 s).

  ```rust
  use drasi_plugin_sdk::testing::{Offer, SourceConformance, SourceProbe, TestHost};

  struct Probe; // offers one event through the source's external interface
  #[async_trait::async_trait]
  impl SourceProbe for Probe {
      async fn offer(&self, configuration: &serde_json::Value) -> anyhow::Result<Offer> { /* ... */ }
  }

  async fn conformance() -> anyhow::Result<()> {
      let suite = SourceConformance::new(&MySourceFactory, "<component uuid>")?
          .with_host(TestHost::default());
      suite.lifecycle(config.clone(), &Probe).await?;
      suite.cancelled_start(config.clone(), &Probe).await?;
      suite.erase(config.clone()).await?;
      suite.dispose_matrix(config.clone()).await?;
      suite.configuration_round_trip(&[config.clone()])?;
      suite.change_matrix(&config, &cases)?;
      suite.apply(current, proposed, &Probe).await
  }
  ```

- **Paired bootstrap providers.** A source that coordinates a paired kind
  runs `PairedBootstrapConformance` in its own crate, with the paired
  factory rebuilt from its `*-common` protocol
  (`PairedBootstrapFactory::new(<kind>, coordination::protocol(..))`), or
  the bootstrap crate runs it against its own factory with the source as a
  dev-dependency (`drasi-bootstrap-provider-github`); see the
  [bootstrap provider standard](../bootstrap-providers/STANDARD.md#tests).
  `declaration` and `coordinator_rules` need no external system; `session`
  and `handover` need the source's data.
- **Examples.**
  - The SQLite source is the reference (`sqlite/src/tests.rs`
    `journal_conformance`). Its journal factory runs the kit with its
    progress view bound and without coordination. Its coordinated mode runs
    the paired kit, whose `handover` starts the source the coordinator
    builds after a subscriber's coordinated snapshot.
  - The SQL Server source runs every scenario and the paired kit against
    the in-memory CDC database, through the production factory with
    in-memory connectors (`mssql/src/component/tests/conformance.rs`).
  - The PostgreSQL and MySQL sources run `change_matrix`,
    `configuration_round_trip` and the paired `declaration` and
    `coordinator_rules` in their unit tests. Their container suites
    (`tests/conformance.rs`) run the rest, and the paired `session` and
    `handover`, against a live server.
  - A pull source with no external interface (the counter) uses a probe
    that accepts every offer.

### Loaded library

The kit also drives a built dynamic library through the Host SDK
(`drasi_host_sdk::plugins::conformance::LoadedTarget`, feature
`test-support`), with the same probe:
`SourceConformance::with_target(LoadedTarget::load(path, kind)?, id)?`.
The Host SDK's `tests/plugin_conformance.rs` and `tests/mock_source.rs` hold
these runs; a source whose linked scenarios run should run them loaded too.
A loaded run acknowledges a repeated, completed transition (a second Start)
instead of refusing it, so a Host retry after a lost reply is safe. The
loaded target binds no Host service, so a source that needs one runs linked;
`apply` needs the linked factory.

### Tests the source writes itself

The kit checks none of these rules from the body of this standard; cover
each that applies with the crate's own tests:

1. A source not bound to admission gates its workers while paused
   ([Workers](#workers-pausing-and-reconnecting)). The graph calls no `next`
   while paused, so the kit cannot observe it.
2. `declare` and `create` do no I/O.
3. Reconnection stays within `reconnectBudgetMs`, and a zero budget reports
   the failure (`mssql/src/component/tests.rs`).
4. `Drain` finishes the unit in flight.
5. Stop on expiry is retryable and keeps ownership of the worker.
6. Stop does not report an earlier failure or reported panic again.
7. Numbering continues above `output_sequence_floors` (the kit passes no
   floors; `counter/src/component/tests.rs`).
8. Element keys are stable per upstream item.
9. `execution_context` carries the trace context.
10. History beyond the view is bounded while `history_unheld`, and the loss
    is recorded.
11. Catch-up through `open_catch_up`, or `rereads` with a
    `SourceRereadCheck`.
12. `replay_retention` is returned only where replayable history is
    retained.
13. Credentials are never persisted.
14. `Erase` removes only owned external state.
15. Logs use the levels in [Errors](#errors-retries-and-observability).

### Declarations, definition and behaviour

- **Declarations.** Test the kind lists, each variant's claims and
  relations, and the refusals naming their settings through
  `checked_declaration` (`testing::KindDeclarations`: `declare`, `refusal`,
  `change`; `claim_sets`), with secret placeholders at `unresolved`.
- **Definition and export.** Test that `plugin()` is accepted and, under
  `#[cfg(feature = "dynamic-plugin")]`, that the exported metadata decodes
  (`testing::exported_metadata(drasi_plugin_metadata)`); run the crate's
  tests with `--features dynamic-plugin` too.
- **Behaviour.** Cover the external system for real in a container suite
  (`#[ignore]`, discovered by `.github/workflows/test-integration.yml`; the
  PostgreSQL and MySQL `tests/conformance.rs`), the security boundaries
  (authentication, exposure refusals, TLS), each live update, and a crash
  and restart matrix wherever recovery is claimed. A source crate depends
  on no DrasiLib crate, even for tests: suites that build DrasiLib graphs
  from the plugin live with the Host SDK (`components/host-sdk/tests`).

## Documentation

These rules apply to every component crate.

- **`README.md`**: what the crate provides (kinds, implementation and
  configuration versions, ports), how to build it as a dynamic plugin and
  link it statically, a short example, and links to the two documents
  below.
- **`DESIGN.md`**: purpose and scope; architecture; the capture or admission
  mechanism; data mapping (labels, element IDs, type mapping, time);
  ordering, checkpoints and recovery; owned versus borrowed state;
  behaviour at each lifecycle hook, including why Pause has nothing to gate
  when that is so; management classification; security model; failure
  model; observability; known limitations.
- **`CONFIGURATION.md`**: every field (type, default, range, required,
  secret, change mark and update boundary); examples; request or wire
  formats; external prerequisites (privileges, server settings, versions);
  credentials; update rules; removal and erase behaviour; an operations
  runbook and troubleshooting.
- **Rust documentation.** Crate-level `//!` documentation, and doc comments
  on public items, configuration fields and every lifecycle hook whose
  behaviour is not obvious (why `initialize` does nothing, what `dispose`
  erases).
- Keep the three documents and the code in agreement; a link to another
  document resolves.

## Checklist

**Crate and packaging**

- [ ] Package `drasi-source-<name>` (or role-free for a multi-role plugin); kinds `<publisher>.source/<name>`.
- [ ] `crate-type = ["lib", "cdylib"]`, `dynamic-plugin` feature, `[package.metadata.drasi-plugin]` with `abi-version` and `name`, workspace lints.
- [ ] Drasi dependencies are `drasi-plugin-sdk` and `*-common` crates only; the same system's source and bootstrap provider share mapping and element IDs through a `*-common` crate.
- [ ] Crate root has `//!` docs, `#![warn(unreachable_pub)]` and the no-panic lint block.
- [ ] Files `lib.rs`, `config.rs`, `component.rs` (plus optional `worker.rs`, `coordinator.rs`, `management.rs`); no `mod.rs`, no `#[path]`.
- [ ] Names: `<Kind>Factory` or `<Name>SourceFactory`, `<Name>Source`, `<Name>SourceConfig`, `definition()`, `PLUGIN_ID`, `pub const <NAME>_KIND`.
- [ ] `plugin()` is configuration-only; `export_plugin!(plugin())` only under `dynamic-plugin`.
- [ ] SDK items imported by their one path; no `__host` in production code.

**Factory and declaration**

- [ ] `metadata` publishes the schema, ports, capabilities, record namespace of every output and the four kind lists.
- [ ] Factory-level implementations present exactly when declared.
- [ ] `declare` is pure, uses the `create` parser, refuses with a `ConfigurationRefusal` naming the setting (secret settings by name).
- [ ] Claims are exactly the instance's: admission identity through `source_declaration`; `persistence` + `restartableOutput` + progress-slot `persistence` for persistent progress; `stableComponentIds` for ID-named external state; `identity` for a bound identity; `startingState` for an output snapshot; no `secrets`, admission `persistence` or storage services.
- [ ] Relations declared: coordination offer, element identity, `rereads`, `startsAfterSubscribers` where they apply.
- [ ] `create` does no I/O, starts nothing, keeps bound services and refuses a missing required one by name.

**Lifecycle**

- [ ] `initialize` checks only connection-free prerequisites; nothing else.
- [ ] `start` refuses a second Start, runs inside `ctx.scope().run`, takes the incarnation and credentials (never persisted), keeps a cleanup guard until Stop succeeds; a failed or cancelled Start is fully undone by Stop.
- [ ] Workers registered with `own_component_worker`/`own_component_blocking_worker` (or `spawn_component_worker`), signalled with `StopSignal`, joined with the `join_owned_worker*`/`cancel_owned_worker` helpers.
- [ ] Reconnection through `reconnect_loop` within `reconnectBudgetMs`, with `Reconnect::report` not logging; unbounded retry loops paced with `Pacing`.
- [ ] `pause` gates every worker and admission path through `PauseControl`, or returns `unsupported`; a pull-only source succeeds and documents why; expiry or cancellation leaves it running; Pause of a source that is not running succeeds; liveness traffic continues.
- [ ] `resume` reopens exactly what Pause closed, at the position Pause held.
- [ ] `next` is cancel-safe (it takes an event and advances only in the step that returns it), returns `None` only when exhausted and reports a worker failure once, classified.
- [ ] `stop` drains or aborts by mode within the deadline, returns retryable with ownership kept on expiry, releases the activation's credentials, succeeds before Start and when stopped, and never reports an earlier failure or reported panic.
- [ ] `dispose` implements both intents; `Erase` removes only owned external state, idempotently, within the context's deadline, with `ctx.credentials()` when declared.
- [ ] `erases_owned_state` declared exactly when the kind can own external state; `owned_state_inventory` only with it, listing no live owner's state and erasing as Dispose does.

**Output**

- [ ] Envelopes encoded with `GraphChangeCodec` on the declared port and the derived stream.
- [ ] Element IDs in the declared record namespace and stable per upstream item; `effective_from` documented.
- [ ] Numbering continues above `output_sequence_floors`; identities use the assigned incarnation within `INCARNATION_BLOCK`.
- [ ] Trace context set from the incoming request or the worker's current context.
- [ ] Optional readers (`source_schema_reader`, `output_readers`, `reread_check`) do no I/O to obtain and never wait on processing; an output snapshot is listed in `output_snapshots` and claims `startingState`.

**Host services and progress**

- [ ] Every Host service declared once in `Capabilities::services`; no contradictory pair.
- [ ] Admission sources publish only through `HostAdmission` and report a fatal failure with `report_failure`.
- [ ] Non-position state in `component_state`, committed with admitted input where admission is durable and restored at Start; only metadata requiring an atomic commit with a source-owned replay journal may live there, with documented and tested durability, ownership and erase. Replay positions only in source progress.
- [ ] Activation credentials: endpoint named from configuration alone, taken at Start and erasing Dispose, never persisted.
- [ ] Progress sources resume after the confirmed position, confirm history only up to the view, wait for readiness within the Start budget, serve every subscriber without per-subscriber state.
- [ ] History beyond the view bounded while `history_unheld`, with the loss recorded.
- [ ] Returning subscribers caught up by `open_catch_up` or by `rereads` with a `SourceRereadCheck`.
- [ ] `replay_retention` only where replayable history is retained.

**Configuration**

- [ ] camelCase keys, `deny_unknown_fields` everywhere, one parser for `create` and `declare`, schema generated from the parser's types.
- [ ] Every field described, every default equal to the serde default, ranges published and enforced.
- [ ] `stream` and other graph-filled settings marked derived.
- [ ] Secrets marked per field, never printed by `Debug`.
- [ ] Every field change-marked (`state`, `runtime`, `live`); `fingerprint_version` raised when meaning changes.
- [ ] Listeners loopback by default; non-loopback admission requires authentication or `allowUnauthenticated`.
- [ ] `configuration()` returns the running configuration, including after an update.

**Management**

- [ ] `management` and `update_modes` declared exactly when live updates exist.
- [ ] `assess` pure, field by field, never raising the fingerprints' boundary; a change the live object cannot take answers unsupported, a failure is an error.
- [ ] `apply` refuses (unchanged object) a stale configuration, a changed plan, an invalid proposal or a wrong boundary: in place only inside a completed Pause or on a stopped component, a restart only when stopped; `configuration()` then returns the proposal.

**Errors and observability**

- [ ] Failures classified, causes kept; transient failures retried with bounded backoff; no silent position fallback.
- [ ] No panics on paths reachable from the boundary; `// INVARIANT:` and `// SAFETY:` where required; locks through `contracts::sync`.
- [ ] Logs through `log`, once, at the right level, without repeating the component ID inside its scope.

**Tests**

- [ ] `SourceConformance` scenarios that apply (`lifecycle`, `cancelled_start`, `dispose_matrix`, `erase`, `configuration_round_trip`, `change_matrix`, and `dispose_after_failed_initialize` and `apply` where they apply), with the declared Host services bound, on both Tokio flavours; a scenario that cannot apply says why in one comment; scenarios whose Start needs an external system run in the container suite.
- [ ] `PairedBootstrapConformance` for every paired kind the source coordinates.
- [ ] Own tests for each rule the kit does not check ([Tests the source writes itself](#tests-the-source-writes-itself)).
- [ ] Where the kit's linked scenarios run, the same scenarios run against the loaded library (should).
- [ ] Declaration tests: lists reached, claims per variant, refusals named, secrets outside fingerprints.
- [ ] `plugin()` accepted; exported metadata checked under `dynamic-plugin`.
- [ ] Container suite for the real system, security boundaries, live updates and recovery; no DrasiLib dependency, even for tests.

**Documentation**

- [ ] `README.md`, `DESIGN.md` and `CONFIGURATION.md` with the listed content, matching the code.
- [ ] Crate docs and doc comments on public items, configuration fields and non-obvious hooks.
