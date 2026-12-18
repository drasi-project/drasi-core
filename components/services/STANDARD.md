# Service standard

This guide states what a service must do beyond compiling against the plugin
SDK. A service is a `Factory` whose components implement `PluginComponent`
and `PluginService`. It is written for a Rust developer who knows Drasi; the
[plugin SDK guide](../plugin-sdk/README.md) documents the SDK contracts, and
the developer guide teaches the role in
[Run a service beside the graph](../../lib/docs/developer-guide/README.md#run-a-service-beside-the-graph).
Each rule is stated once, in the section it belongs to; the
[checklist](#checklist) at the end lists them all.

A service is a graph component with no data ports. It reads no input and
publishes no output; its work is `PluginService::run`, which the graph calls
while the service is started and not paused. A definition declares a service
under `services`, with no `inputs`, and no component can read it (an input
`from` a service is refused). Use one for work that belongs to the
application's lifecycle but not to its data flow: a status endpoint, a
housekeeping task, a report.

## Examples

No production service crate exists yet; `components/services/` holds this
standard only. These are the services in the repository:

| Implementation | Kind | What it shows |
|---|---|---|
| `lib/docs/developer-guide/stockroom/src/extensions/summary.rs`: `ReorderSummaryServiceFactory`, `ReorderSummaryService` | `stockroom.service/reorder-summary` | The worked example: metadata, a pure `declare`, `create`, a `run` that keeps what must survive a pause in the object, on-demand credentials. Copy its structure. |
| `components/instance-host/tests/fixtures/instance_host_fixture.rs`: `Factory`, `Service` | `fixture.service/instance-host` | The service the child-instance tests (`components/instance-host/tests/processes.rs`) load into an isolation group. Its `mode` setting injects faults on purpose (`create-error` and `start-error` refuse construction and Start, `pending-stop` is a `stop` that never returns, `block` is a `run` that never yields); do not copy it. |
| `components/plugin-sdk/tests/fixtures/telemetry_fixture.rs`: `Factory`, `Probe` | `test.service/telemetry` | Metrics registered in `create` (`ScopedMetricEmitter::current`), and a worker that `run` registers (`spawn_owned_scoped_worker`) and joins. |
| `components/plugin-sdk/src/export/tests/lifecycle.rs`: `Probe`, test `wakeups_remain_independent_and_service_run_is_not_a_lifecycle_alias` | `fixture.service/lifecycle` | What the exported ABI enforces: `run` only while started and not paused. |
| `components/host-sdk/src/plugins/tests.rs`: `TestComponent`, test `real_c_interfaces_preserve_envelopes_configuration_and_service_lifecycle` | `test.service/service` | `run` driven through the loaded C ABI. |
| `lib/src/application/constructor.rs`: `KINDS`, `ApplicationConstructor` | `drasi.service/application` | Not a plugin: a service the program constructs in process and supplies by name ([application components](../../docs/reference/graph-definition.md#application-components)). This standard does not cover it. |

Where a rule below has no example, it says so.

## Types and traits

Every item is in `drasi-plugin-sdk`, the only Drasi crate a service depends
on.

| Item | Path | Use |
|---|---|---|
| `Factory` | `drasi_plugin_sdk::Factory` | Required: `metadata`, `configuration`, `declare`, `create`. Optional: `activation_credentials` (exactly when `HostServices::activation_credentials` is declared), `owned_state_inventory` (exactly when `Capabilities::owned_state_inventory` is declared). `bootstrap_coordination` and `supports_query_instrumentation` do not apply. |
| `FactoryMetadata` | `drasi_plugin_sdk::FactoryMetadata` | The kind's declarations. There is no service constructor; see [Declaring the kind](#declaring-the-kind). |
| `Capabilities`, `HostServices` | `drasi_plugin_sdk` | The capabilities and Host services the kind declares. |
| `KindCapabilities`, `Claim`, `Capability` | `drasi_plugin_sdk::contracts` | The kind's four claim lists and an instance's claims. |
| `DeclareRequest`, `CreateRequest` | `drasi_plugin_sdk::wire` | The inputs of `declare` and `create`. `DeclareRequest::declaration()` is the empty declaration; `bound(slot)` says whether a slot is bound. |
| `InstanceDeclaration`, `ConfigurationRefusal` | `drasi_plugin_sdk::contracts` | What `declare` returns, and a refusal that names a setting (`ConfigurationRefusal::ensure`). |
| `ServiceBindings`, `ControlSender` | `drasi_plugin_sdk` | What `create` receives. A service uses only `ServiceBindings::credentials`. |
| `Component::Service`, `CreatedComponent` | `drasi_plugin_sdk` | What `create` returns: `Ok(Component::Service(Box::new(service)).into())`. |
| `PluginComponent` | `drasi_plugin_sdk::PluginComponent` | Required: `descriptor`, `configuration` and the six hooks. Optional: `management` (exactly when `Capabilities::management` is declared). Its other optional methods (`input_bindings`, `output_readers`, `input_position_policy`) need ports or another role and stay at their defaults. |
| `PluginService` | `drasi_plugin_sdk::PluginService` (also in the prelude) | Required: `run`. |
| `PluginManagement` | `drasi_plugin_sdk::PluginManagement` | `assess` and `apply`, for a service that takes changes while it runs. |
| `passive_lifecycle!` | `drasi_plugin_sdk::passive_lifecycle` | Implements the named hooks as `nothing_to_do()`, inside an `#[async_trait]` impl. |
| Contexts, results, errors | `drasi_plugin_sdk::lifecycle` | `InitializeContext`, `StartContext`, `PauseContext`, `ResumeContext`, `StopContext` (`mode()`), `DisposeContext` (`reason()`, `intent()`, `erases_owned_state()`, `attempt()`), `LifecycleResult`, `LifecycleError` (`retryable`, `terminal`, `unsupported`, `cancelled`, `new(kind, cause)`), `FailureKind`, `nothing_to_do`, `unsupported`. Every context has `scope()`, `deadline()` and `cancellation()`; `scope().run(work)` bounds `work` by both. |
| `ActivationScope`, `PauseGate`, `PauseControl` | `drasi_plugin_sdk::lifecycle` | One activation's workers: a cancellation token, a gate per worker, `pause`, `resume` and `stop`. `StartContext::activation_scope()` creates one. |
| Owned workers | `drasi_plugin_sdk::contracts::runtime::workers` | `own_component_worker`, `spawn_owned_component_worker`, `spawn_owned_scoped_worker` (and their blocking forms) register a worker that keeps the component's log attribution and reports a panic when it happens; `join_owned_worker` and `join_owned_worker_gracefully` join it. |
| `CredentialService`, `CredentialRequest`, `Credentials`, `CredentialError` | `drasi_plugin_sdk` | On-demand credentials from the bound identity provider. |
| `config::{Schema, Field, ValueType}`, `contracts::ChangeClass` | `drasi_plugin_sdk` | The published configuration and each field's change class. |
| `ClassifiedError`, `failure_kind` | `drasi_plugin_sdk::contracts` | Classify a `run` failure; the rule that reads a chain's kind. |
| `log` | `drasi_plugin_sdk::log` | Logging. |
| `ScopedMetricEmitter` | `drasi_plugin_sdk::telemetry` | Metric registration. |
| `PluginDefinition`, `export_plugin!` | `drasi_plugin_sdk` | The plugin's definition and its dynamic export. |
| `testing::{ServiceConformance, TestHost, contexts, change_class, create_request, KindDeclarations}` | `drasi_plugin_sdk::testing` (feature `test-support`) | Test support; see [Tests](#tests). |

## Declaring the kind

### Metadata

- The kind is `<publisher>.service/<name>`, for example
  `stockroom.service/reorder-summary`. The SDK refuses a kind whose role
  segment is not `service`, and a package named `drasi-service-<name>` that
  provides a kind of another role.
- The metadata declares `ComponentRole::Service`, no ports and no completion:
  `FactoryMetadata::service(KIND, &schema)`. The SDK refuses a service with a
  data port. Chain `with_capabilities`, `with_kind_capabilities` and
  `with_fingerprint_version` after it (Stockroom's
  `ReorderSummaryServiceFactory::metadata` still builds it with a struct
  update over `FactoryMetadata::source`).
- `metadata.configuration` is the published form of `Factory::configuration`;
  the SDK refuses a plugin whose two differ. Build both from one `Schema`
  function.

### Capabilities and Host services

A service may declare only these; the SDK refuses every other capability for
the service role, because it names a port or belongs to another role.

| Declaration | When | Implementation |
|---|---|---|
| `HostServices::credentials` | The service requests credentials while it runs | Read `ServiceBindings::credentials` in `create` (`summary.rs`, `ReorderSummaryServiceFactory::create`). It is `None` when the definition names no identity provider. |
| `HostServices::activation_credentials` | The service needs credentials at each start | `Factory::activation_credentials` returns an `ActivationCredentialEndpoint`; take the credentials from `StartContext::credentials`, and from `DisposeContext::credentials` for an erasing dispose. No service does this. |
| `Capabilities::erases_owned_state` | The service owns state outside the Host | Erase it in `dispose`; see [Owned state](#owned-state). No service does this. |
| `Capabilities::owned_state_inventory` | Orphaned owned state can be found from a live service's settings | `Factory::owned_state_inventory`; requires `erases_owned_state`. No service does this. |
| `Capabilities::management`, `update_modes` | The live service applies some changes | `PluginComponent::management` returns its `PluginManagement`; see [Changes](#changes-and-management). No service does this. |
| `Capabilities::control`, `readiness` | The service receives control messages, or reports its own readiness (`readiness` requires `control`) | A `PluginControlHandler` in `CreatedComponent::control_handler`. No service does this. |

A service cannot declare `component_state`: the SDK allows it for sources and
reactions only. A service that keeps state keeps it in the system it owns and
erases it there.

### Claims

- Publish the kind's four lists with `with_kind_capabilities`. A service's
  sites are the component and, when it declares a credential service, its
  `identity` slot.
- `Factory::declare` claims exactly what the configured instance does. A
  service that keeps nothing claims nothing (`request.declaration()`,
  `summary.rs`, `ReorderSummaryServiceFactory::declare`).
- A service that uses a bound identity requires `identity`
  (`Claim::component(Capability::Identity)`, in the kind's `mayRequire`, and in
  the declaration when `request.bound("identity")`). A service that cannot
  work without credentials lists it in the kind's `requires` instead and
  requires it in every declaration, so a definition without an identity
  provider is refused. No service does this yet.
- A service that names external state after its component ID requires
  `stableComponentIds`.
- DrasiLib derives `secrets` from secret references; never claim it. Never
  declare a storage service.

### `declare` and `create`

- `declare` is pure: it parses the whole configuration with the same code
  `create` uses and applies every rule the schema cannot express, refusing
  with a `ConfigurationRefusal` that names the setting. It builds nothing and
  performs no I/O. Values at `request.unresolved` are secret placeholders: no
  rule and no claim may depend on them. DrasiLib asks `declare` when a change
  adds or updates the service, and the Host asks again at every build, after
  checking the schema (`summary.rs`, `ReorderSummaryServiceConfig::parse`).
- `create` parses the configuration, builds the descriptor with
  `self.metadata().descriptor(request.id.clone())?`, keeps the bound
  services, and returns the service. It opens nothing, spawns nothing and
  performs no I/O; that belongs to the hooks and `run`.

## Lifecycle

The graph drives a service through
`declare → create → initialize → (start → run → [drop run → pause → resume → run]* → drop run → stop)* → dispose`.
The SDK's exporter refuses an out-of-order call before plugin code runs and
acknowledges a repeated, already completed transition (a second Start)
without calling the hook. It runs no other operation on the object while
`run` is in flight: the graph drops `run` first.

| Step | The service | The graph | Never |
|---|---|---|---|
| `initialize` | Sets up instance-lifetime resources that need no external connection. A service with nothing to set up lists it in `passive_lifecycle!`. | Calls it once per object, before the first start. A failure retires the object; only `dispose(InitializationFailure, Preserve)` follows. | Start work, open listeners or connections, or wait for the graph. |
| `start` | Begins an activation: opens what `run` and its workers need, creates an `ActivationScope` when it owns workers, takes activation credentials. Observes `ctx.cancellation()` and `ctx.deadline()` across every await. Refuses a second start while started (`summary.rs`, `ReorderSummaryService::start`). A failed or cancelled start leaves nothing running. | Calls `run` once `start` succeeds. A failed start is followed by `stop` before a retry or `dispose`. | Run the service's work inside `start`, or use a configuration timeout as the start budget. |
| `run` | Does the service's work; see [`run`](#run). | Runs it in a task it owns. Drops the future to pause or stop. | Block the thread, or rely on code after an `.await` for cleanup. |
| `pause` | Gates every owned worker (`ActivationScope::pause`) or returns `lifecycle::unsupported(...)`. A service whose only work is `run` has nothing left to gate and lists `pause` in `passive_lifecycle!`. A cancelled or expired pause leaves the service running as before. | Drops `run` first, then calls `pause`. | Succeed while a worker still does the service's work. |
| `resume` | Releases exactly what `pause` closed (`ActivationScope::resume`). | Calls `run` again afterwards. | Start or initialize again. |
| `stop` | `Drain` finishes the in-flight unit of work within `ctx.deadline()`; `Abort` cancels promptly. Joins every owned worker (`ActivationScope::stop`, `join_owned_worker`). On expiry returns a retryable error and keeps the unjoined workers, so a retried stop joins them. Keeps instance-lifetime resources for a later start. | Drops `run` first. Uses `Abort` when the object is damaged. Stopping a paused service does not resume it first. | Report an earlier `run` failure, or a worker panic the SDK already reported, as a stop failure. |
| `dispose` | Under `StateIntent::Erase`, erases what the service owns outside the Host, idempotently; then releases instance resources. Under `Preserve`, keeps it. | Calls it once the service is stopped or was never started, with a `DisposeReason` and `StateIntent`; retries a failed dispose with the same reason and intent. The SDK refuses it while the service is started. | Erase borrowed or shared state, or stop itself. |
| `assess` / `apply` | See [Changes](#changes-and-management). | Applies an in-place change at a completed pause, a restart change while stopped. | |

### `run`

- The graph runs `run` while the service is started and not paused. The
  exported ABI refuses `run` at any other time.
- The future can be dropped at any `.await`: at every pause and stop. Keep
  what must survive in the object, not in `run`'s locals (`summary.rs`, the
  `reported` field of `ReorderSummaryService`), and never rely on code after an
  `.await` in `run` for cleanup.
- Yield at every wait. A future that blocks its thread cannot be dropped, so
  the graph can neither pause nor stop the service (the instance-host
  fixture's `block` mode does this on purpose, to test that the parent can
  end the child instance). Put blocking work in an owned blocking worker.
- Work `run` spawns outlives a dropped `run` future. Register it in a slot of
  the object (`spawn_owned_component_worker`, `spawn_owned_scoped_worker`), and
  join it in `run` before it returns (`telemetry_fixture.rs`, `Probe::run`)
  or in `pause` and `stop`.
- Return `Ok(())` only when the service's work is finished. The graph then
  records the service as exhausted and calls `run` no more.
- Return an error for a failure. The graph fails the component as for any
  processing failure, by the error's kind; see [Errors](#errors).
- `run` is a processing operation, not a lifecycle hook. Start, pause, resume
  and stop stay in the hooks.

### Owned workers

- A worker that works on its own (a listener, a timer, a connection) belongs
  to the activation: create it in `start`, or in `run` into a slot of the
  object, never in `create` or `initialize`.
- Each such worker takes a `PauseGate` (`ActivationScope::gate`) and calls
  `gate.wait_running().await` where it holds no open unit of work, so
  `ActivationScope::pause` returns only when every worker has stopped working.
  A request handler that is not a worker observes its own `PauseControl`'s
  `requests()` and refuses new work while a Pause is requested.
- A service that cannot settle its workers while paused returns
  `unsupported` from `pause`.
- `stop` joins every worker within the hook's deadline. A dropped `run`
  future proves nothing about them.
- Register workers so their logs carry the component and a failure is
  reported once, when it happens: `ActivationScope::spawn` does both (as
  `workers::spawn_component_worker` does), and so do the `workers` functions
  for a worker kept in a slot of the object, gated with a `PauseGate` from
  `ActivationScope::gate` or `PauseControl::gate`. A panic, or an error an
  `ActivationScope` worker returns before Stop begins, fails the activation
  with a retryable processing failure when it happens; `ActivationScope::stop`
  then logs it at debug and succeeds, and fails only for an error returned
  while stopping or a worker still running at the deadline.

No service owns a worker of its own beyond `run`; the
[source standard](../sources/STANDARD.md) shows these helpers in use.

## Configuration

- One flat object of lowerCamelCase keys, every field described
  (`PluginDefinition::new` refuses an undescribed one), unknown fields refused
  (`#[serde(rename_all = "camelCase", deny_unknown_fields)]`), each published
  default equal to the parser's (`summary.rs`: `interval_ms` is both the serde
  default and the field's `default`).
- Generate the published schema and parse the configuration from the same
  types and functions.
- Mark each secret field with `Field::secret()`; a definition then accepts
  only a secret reference there. `Debug` never prints a secret
  (`drasi_plugin_sdk::contracts::SecretString`). A credential the service
  obtains from an identity provider is never persisted or copied into its
  configuration.
- A derived setting (`Field::derived`) is filled by DrasiLib and never
  written by an author. A service has no ports or store, so only
  `componentId`, `instanceId` and `graphId` have a value for it. No service
  uses one.
- `PluginComponent::configuration` returns exactly the configuration the
  object runs with, including after an applied change, and it round-trips
  through `create`.

## Changes and management

- Mark every field with `Field::change`. The marks give the fingerprints, and
  the fingerprints plan every change:
  - `state` (unmarked): the state the service owns outside the Host no longer
    applies. The graph recreates the service, disposing the old object with
    `(Replacement, Erase)`. A service that owns no state marks no field
    `state`.
  - `runtime`: the service must be built again and keeps its state.
  - `live`: the running service applies the change in place.
- Without management, the graph recreates the service for every change. A
  `live` mark then gains nothing; mark such a field `runtime`
  (`summary.rs`, `definition()`: both fields are `runtime`).
- A service that takes changes while it runs declares `management: true`
  with the boundaries it applies in `update_modes` (`InPlace`, `Restart`;
  never `Recreate`), and returns its `PluginManagement` from `management`.
  `assess` is side-effect free and may only lower the boundary within the
  change's class (`drasi_plugin_sdk::update_planning::BoundaryPlanner`).
  `apply` returns `Refused`, leaving the object unchanged, unless the
  request's current configuration equals the object's, the plan still
  matches and the proposed configuration validates. No service does this;
  the source standard's management section applies unchanged.
- Raise `fingerprint_version` only when the meaning of the fingerprints
  changes; a changed version is a state change of every instance.

## Owned state

- A service that owns state outside the Host (files, remote objects, rows)
  declares `erases_owned_state` and erases exactly that state when
  `ctx.erases_owned_state()`, including during `(Replacement, Erase)`.
  "Already gone" is success, and a retry repeats safely.
- The Host asks for `Erase` on every deletion whether or not
  `erases_owned_state` is declared; a service that owns nothing completes it
  as a no-op (`passive_lifecycle!(dispose)`).
- On-demand credentials work during an erasing dispose, as during an
  activation.
- An owned-state inventory reuses the erasing dispose's code.

## Errors

- A hook returns a classified `LifecycleError`: `retryable` for a failure a
  retry can cure, `LifecycleError::new(FailureKind::Configuration, ...)` for a
  configuration the service can never run, `Authentication` for refused
  credentials, `unsupported` for an operation the service does not support,
  `cancelled` when it observed cancellation. `?` on an `anyhow::Error`
  classifies it by `failure_kind` and makes it `permanent` when the chain has
  no kind.
- `run` returns an `anyhow::Error` with its kind in the chain: a
  `LifecycleError` or `ClassifiedError::new(kind, cause)` cause, or a typed
  error `failure_kind` knows. An I/O error or elapsed timeout is transient;
  anything else is permanent. Only `transient` and `cancelled` are retried on
  the same owner.
- A `CredentialError` from `CredentialService::request` is classified only
  where `run`'s error crosses the plugin interface (refused, missing or
  invalid credentials are `authentication`, a busy or unavailable provider is
  `transient`). Neither `failure_kind` nor `LifecycleError`'s conversion reads
  it, so in a hook, and in a test of `run`, classify it yourself with
  `CredentialError::failure_kind`.
- Keep causes in the chain (`.context(...)`); never flatten them into a
  string.
- No panics in library code: the crate root carries the root
  [AGENTS.md](../../AGENTS.md) lint set, and an `expect` on a true invariant
  carries an item-level `#[allow(clippy::expect_used)]` and an
  `// INVARIANT:` comment. Every `unsafe` block starts with a `// SAFETY:`
  comment.

## Observability

- Log through `drasi_plugin_sdk::log`. A loaded library receives the Host's
  logger; never install a logger, tracing subscriber or exporter, and never
  write to stdout or stderr.
- Records made in a hook, in `run` or in a registered worker carry the
  component through its telemetry scope; do not repeat the component ID in
  the text. A record made outside the scope (a `Drop`, an unregistered task)
  names the component.
- Levels: `error` when the service failed and needs action, `warn` when it
  is degraded and continuing, `info` for a lifecycle transition, `debug` for
  a fact already reported.
- Register metrics in `create` with `ScopedMetricEmitter::current()`
  (`telemetry_fixture.rs`, `Factory::create`). The graph records each `run`
  as the component's `run` operation.

## Tests

Each service crate runs `drasi_plugin_sdk::testing::ServiceConformance`
(feature `test-support`) on both Tokio flavours where the service spawns
work. The kit constructs through the factory as a Host does, in a graph
scope with the declared credential services bound to test doubles
(`testing::TestHost`; activation credentials reach every Start and
erasing Dispose), checks that the factory declares the service role and no
ports and that the service returns exactly the declared handlers, and runs
`run` as the graph does: until it returns or for `testing::SETTLE`, after
which it is dropped, and never again once it returned `Ok`.

| Scenario | Checks |
|---|---|
| `lifecycle(config)` | Stop before Start, Start, a refused second Start, `run`, Pause (or `unsupported`) after `run` is dropped, Resume and `run`, Drain, a restart and `run`, Abort, a preserving dispose; `run` never fails |
| `cancelled_start(config)` | a pre-cancelled Start reports `cancelled`, or succeeds when it awaits nothing; after Stop the service starts and runs |
| `dispose_matrix(config)` | every dispose reason with each intent the Host requests (`testing::DISPOSE_MATRIX`, `(Replacement, Erase)` included) |
| `erase(config)` | an erasing dispose succeeds twice |
| `dispose_after_failed_initialize(bad)` | a failed Initialize is classified and the object disposes |
| `configuration_round_trip(&[...])` | the factory publishes configuration details; `configuration()` round-trips through `create`, keys are camelCase, published defaults equal the parsed ones |
| `change_matrix(&base, &cases)` | the change class of each case (`None` expects a refusal) |
| `apply(current, proposed)` | an update at its assessed boundary, the exposed configuration and `run` afterwards; refused when the service exports no management, the change is unsupported, or its boundary is `Replace` (not a retained-object update) |

```rust
let suite = drasi_plugin_sdk::testing::ServiceConformance::new(&MyServiceFactory, "<component uuid>")?;
suite.lifecycle(config.clone()).await?;
suite.cancelled_start(config.clone()).await?;
suite.dispose_matrix(config.clone()).await?;
suite.erase(config.clone()).await?;
suite.configuration_round_trip(&[config.clone()])?;
suite.change_matrix(&config, &cases)?;
```

`ServiceConformance::with_host(TestHost)` binds other Host services, for
example different credentials, and `id()` returns the service's component
identifier for assertions.

The kit's own test (`plugin-sdk/src/testing/service.rs`,
`a_service_passes_the_kit`) is the reference until a service crate exists.
Each crate also tests what no kit scenario can see from outside:

- `run` and every owned worker never block a runtime thread (blocking work
  runs in an owned blocking worker, [Owned workers](#owned-workers));
- every worker the service spawns is registered with its activation and
  joined at Stop;
- credentials it receives are never persisted, logged or copied into
  configuration or state;
- the plugin definition builds (`plugin()` succeeds, which runs
  `PluginDefinition::new`'s checks);
- the kind's lists and each configuration's claims and refusals
  (`testing::KindDeclarations`), each refusal naming its setting;
- that a pause drops `run` with the object's state kept, and that a pause
  either gates every owned worker or returns `unsupported`;
- with `dynamic-plugin`, that the built library loads and publishes the kind
  (`drasi_host_sdk::plugins::conformance::LoadedTarget::load(path, kind)`,
  then its `metadata` and `fingerprints`). The loaded targets build only
  sources and reactions, so a loaded service's lifecycle cannot be driven by
  them.

## Packaging

- Package `drasi-service-<name>` in `components/services/<name>/`, depending
  on `drasi-plugin-sdk` alone among Drasi crates (shared `*-common` crates
  excepted).
- `[package.metadata.drasi-plugin]` with `abi-version` and `name`
  (`service-<name>`), a `dynamic-plugin` feature, and
  `crate-type = ["lib", "cdylib"]`
  (`components/reactions/log/Cargo.toml` shows the shape).
- `lib.rs` holds the kind constant (`<NAME>_KIND`, the kind's name in upper
  snake case), the factory, `plugin()` and the export;
  `config.rs` the configuration and `definition()`, which publishes its
  schema; `component.rs` the service; optional `worker.rs` and
  `management.rs`. A module with children is `foo.rs` beside `foo/`, never
  `foo/mod.rs`, and production code has no `#[path]`.
- Names follow the factory: `<Name>ServiceFactory`, `<Name>Service`,
  `<Name>ServiceConfig`.
- `plugin()` returns `PluginDefinition::new(PLUGIN_ID, env!("CARGO_PKG_VERSION"), factories, Vec::new())`:
  a service uses no record schema. Export it with
  `#[cfg(feature = "dynamic-plugin")] drasi_plugin_sdk::export_plugin!(plugin());`.
- Verify discovery with `cargo run --locked -p xtask -- list-plugins`.

## Documentation

Each service crate contains:

- `README.md`: what the service does and what it owns, linking to the two
  documents below;
- `CONFIGURATION.md`: every field (type, default, range, required, secret,
  change class), an example `services` entry, credentials, removal and erase
  behaviour;
- `DESIGN.md`: the work `run` does and what it keeps in the object, owned
  workers and state, each hook's behaviour (pause in particular), management,
  the failure model and known limitations;
- crate-level `//!` documentation and doc comments on public items and
  configuration fields.

## Checklist

Kind and metadata

- [ ] The kind is `<publisher>.service/<name>` and the package
      `drasi-service-<name>`.
- [ ] The metadata declares `ComponentRole::Service` and no ports, built by
      struct update over `FactoryMetadata::source`.
- [ ] `metadata.configuration` and `Factory::configuration` come from one
      schema.
- [ ] Only the capabilities and Host services a service may declare are
      declared, each with its implementation present exactly when declared.
- [ ] The kind publishes its four lists; `declare` claims exactly what the
      instance does: `identity` when it uses a bound identity,
      `stableComponentIds` when it names external state after its ID, never
      `secrets` or a storage service.
- [ ] `declare` is pure, parses the whole configuration with `create`'s code,
      names the setting in every refusal and ignores secret values.
- [ ] `create` builds the descriptor from the metadata, keeps the bound
      services, and opens, spawns and reads nothing.

Lifecycle and `run`

- [ ] `initialize` opens nothing and starts nothing.
- [ ] `start` observes cancellation and the deadline, does none of the
      service's work, refuses a second start, and leaves nothing running
      when it fails.
- [ ] `run` keeps what must survive a pause in the object, never blocks its
      thread, and relies on no code after an `.await` for cleanup.
- [ ] Work `run` spawns is registered in the object and joined.
- [ ] `run` returns `Ok(())` only when its work is finished, and a classified
      error otherwise.
- [ ] `pause` gates every owned worker, and a request handler refuses new
      work while paused, or `pause` returns `unsupported`; it succeeds
      without a gate only when `run` is the service's only work.
- [ ] `resume` reopens exactly what `pause` closed.
- [ ] `stop` drains or aborts by mode, joins every worker within the
      deadline, returns a retryable error on expiry, and does not report
      earlier failures.
- [ ] `dispose` erases owned state only under `Erase`, idempotently,
      including for `(Replacement, Erase)`; `erases_owned_state` is declared
      exactly when the service owns such state, and an owned-state inventory
      reuses the erasing code.
- [ ] Owned workers are created per activation, gated, registered with the
      `workers` functions and joined.

Configuration and changes

- [ ] Keys are lowerCamelCase, every field is described, unknown fields are
      refused, published defaults equal the parser's, and the schema and the
      parser come from the same types.
- [ ] Secret fields are marked `Field::secret()`, never printed, and
      credentials are never persisted.
- [ ] `configuration()` returns the running configuration and round-trips
      through `create`.
- [ ] Every field has an explicit change class; `state` only where owned
      state no longer applies, `live` only with management.
- [ ] Management, when declared, lists its boundaries, assesses without side
      effects and refuses a stale or invalid `apply`.
- [ ] `fingerprint_version` changes only when the fingerprints' meaning
      changes.

Errors and observability

- [ ] Every hook and `run` failure carries its kind and its causes.
- [ ] The crate root carries the no-panic lint set; every `expect` has an
      `// INVARIANT:` comment and every `unsafe` block a `// SAFETY:` comment.
- [ ] Logging goes through `drasi_plugin_sdk::log`, at the right level,
      without the component ID in the text; nothing writes to stdout or
      stderr; metrics are registered in `create`.

Tests, packaging and documentation

- [ ] `ServiceConformance` runs `lifecycle`, `cancelled_start`, `dispose_matrix`, `erase`,
      `configuration_round_trip`, `change_matrix`, and `apply` and
      `dispose_after_failed_initialize` where they apply; the other tests in
      [Tests](#tests) exist and pass, and, with `dynamic-plugin`, the built
      library loads and publishes the kind.
- [ ] `Cargo.toml` declares `[package.metadata.drasi-plugin]`, the
      `dynamic-plugin` feature and both crate types; `export_plugin!` is
      gated behind `dynamic-plugin`.
- [ ] The module layout and names follow [Packaging](#packaging), and
      `xtask list-plugins` discovers the plugin.
- [ ] `README.md`, `CONFIGURATION.md` and `DESIGN.md` exist and are current,
      and the crate and its public items have doc comments.
