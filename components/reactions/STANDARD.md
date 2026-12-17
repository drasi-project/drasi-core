# Reaction standard

This is the definitive guide to writing a reaction: a component that
delivers the changes on its inputs to something outside the graph and has no
outputs. It applies to every crate in `components/reactions/`. It assumes you
know Rust and Drasi; it states what the SDK gives you, what each part of a
reaction must do, and the rules the reaction must follow. **MUST** and
**MUST NOT** are requirements; **SHOULD** is the expected practice, and a
reaction that departs from it says why in its `DESIGN.md`. The
[checklist](#checklist) at the end repeats every requirement as one checkable
item.

Read with it:

- [Write a reaction plugin](../../lib/docs/developer-guide/README.md#21-write-a-reaction-plugin)
  in the developer guide, which builds one step by step;
- the [reaction input contract](REACTION-INPUT.md): what every reaction
  receives and how it projects a change;
- the [plugin SDK guide](../plugin-sdk/README.md) and the
  [capability reference](../../docs/reference/capabilities.md).

The HTTP (`http/`), gRPC (`grpc/`), SSE (`sse/`) and log (`log/`) reactions are
the reference implementations of a plain reaction; the stored-procedure
reactions (`storedproc-*/`, implemented once in
[`storedproc-common`](../storedproc-common/README.md)) are the reference for a
delivery reaction. Examples below cite their code by path and symbol. The
bridge reaction (`drasi.reaction/bridge`) is DrasiLib's internal
infrastructure, not a plugin, and this standard does not govern it
([its design](../bridge/DESIGN.md)).

## Contents

- [Choose the reaction's shape](#choose-the-reactions-shape)
- [Crate, package and kind](#crate-package-and-kind)
- [The types you implement and use](#the-types-you-implement-and-use)
- [The factory](#the-factory)
- [Configuration](#configuration)
- [Declaration: claims, refusals and fingerprints](#declaration-claims-refusals-and-fingerprints)
- [Lifecycle](#lifecycle)
- [Input: decoding, outputs and templates](#input-decoding-outputs-and-templates)
- [Delivery profile](#delivery-profile)
- [Delivery failures](#delivery-failures)
- [Delivery reactions](#delivery-reactions)
- [Host-collected batches](#host-collected-batches)
- [Starting state](#starting-state)
- [Declared services](#declared-services)
- [Owned state and erasure](#owned-state-and-erasure)
- [Management](#management)
- [Server-style reactions](#server-style-reactions)
- [Operator output and diagnostics](#operator-output-and-diagnostics)
- [Code](#code)
- [Tests](#tests)
- [Documentation](#documentation)
- [Checklist](#checklist)

## Choose the reaction's shape

Every reaction is one of these. Pick the weakest one that gives the
guarantee you need; each row names what you implement and return from
`Factory::create`.

| Shape | Implement | `Component` variant | Declare | Example |
|---|---|---|---|---|
| Plain reaction: it acknowledges each input itself | `PluginComponent` + `PluginReaction` | `Component::Reaction` | completion `Accepted` or `Handled` | `log/src/component.rs` `LogReaction` |
| Plain reaction with Host-collected batches | the same, plus a `PluginReactionBatching` (`policy`, `handle_batch`) returned from `PluginReaction::batching` | `Component::Reaction` | `HostServices::reaction_batching` | `http/src/component.rs` `HttpReaction` |
| Plain reaction that keeps its inputs' current contents | the same, plus `PluginReaction::snapshot_reader` and `SnapshotReader` | `Component::Reaction` | `Capabilities::snapshot_inputs` | none in this directory; `components/testing/src/results_view.rs` |
| External delivery reaction: the Host records each operation's completion | `PluginComponent` + `DeliveryHandler` (together `PluginDeliveryReaction`) | `Component::DeliveryReaction` | `HostServices::delivery_reaction = Some(External)` | `storedproc-common/src/reaction.rs` `StoredProcReaction`; `http/src/delivery_reaction.rs` `HttpDeliveryReaction` |
| Transactional delivery reaction: effects commit in the Host's transaction | `PluginComponent` + `PluginTransactionalDeliveryReaction` | `Component::TransactionalDeliveryReaction` | `HostServices::delivery_reaction = Some(Transactional)` | none in this directory; `components/host-sdk/tests/fixtures/delivery_reaction_fixture.rs` `Handler` |

A delivery reaction is always `Handled`, has no snapshot inputs and cannot
declare Host-collected batches; a transactional one also has no control or
readiness (`DeliveryReactionMode::validate_factory`, `HostServices::validate`
in `components/plugin-sdk/src/metadata.rs`). `PluginDefinition::new`
refuses any other combination.

## Crate, package and kind

- The package is `drasi-reaction-<name>` in `components/reactions/<name>/`.
  A package named for the reaction role may provide only reaction kinds
  (`drasi_contracts::check_package_role`, checked when the definition is
  built).
- `Cargo.toml` declares `crate-type = ["lib", "cdylib"]`, a `dynamic-plugin`
  feature with no dependencies, `[package.metadata.drasi-plugin]` with
  `abi-version = "0.1.0"` and `name = "reaction-<name>"`, `[lints]
  workspace = true` and `rust-version.workspace = true`
  (`capture/Cargo.toml`). Check discovery with `cargo run -p xtask --
  list-plugins`.
- The kind is `<publisher>.reaction/<name>` (`drasi.reaction/http`). The SDK
  refuses a kind whose role segment is not `reaction`. Export it from
  `lib.rs` as `pub const <NAME>_KIND`, `<NAME>` being the kind's name in
  upper snake case (`HTTP_KIND`, `HTTP_DELIVERY_KIND`, `MSSQL_STOREDPROC_KIND`).
- `lib.rs` exports `pub const PLUGIN_ID: &str = env!("CARGO_PKG_NAME")`, a
  `pub fn plugin() -> anyhow::Result<PluginDefinition>` that builds the
  definition with `PluginDefinition::new(PLUGIN_ID,
  env!("CARGO_PKG_VERSION"), factories, vec![GraphChangeCodec::schema()])`,
  and, only under the feature, `drasi_plugin_sdk::export_plugin!(plugin());`
  (`log/src/lib.rs`). The expression passed to `export_plugin!` does no I/O
  and starts nothing.
- Of the Drasi crates, the crate depends on `drasi-plugin-sdk` and shared
  `*-common` crates only. Import contracts from `drasi_plugin_sdk::contracts`, values from
  `drasi_plugin_sdk::types` and the log facade from `drasi_plugin_sdk::log`;
  never depend on `drasi-lib`, `drasi-core` or the Host SDK, not even as a
  dev-dependency or behind a feature. Code that needs DrasiLib, such as a
  receiver an application hosts beside a DrasiLib `DeliveryRunner`, lives in
  a crate of its own that is not a plugin (`components/http-delivery-receiver`
  for the HTTP delivery reaction). `drasi_plugin_sdk::__host` is Host SDK
  internals, used only in tests that load the definition
  (`ExportedPlugin::new`).
- The crate root carries `#![warn(unreachable_pub)]` and the no-panic lint
  block of the root `AGENTS.md` (`capture/src/lib.rs`).
- Files: `lib.rs` (kind constants, factories, `plugin()`, export),
  `config.rs` (the configuration type and its published `definition()`),
  `component.rs` (the component), and as needed `render.rs`, `transport.rs`,
  `delivery.rs`, `management.rs` or `config/<topic>.rs`. A module with
  children is `foo.rs` beside `foo/`, never `foo/mod.rs`; production code
  has no `#[path]`.
- Names follow the kind: the factory `<Name>ReactionFactory`, the component
  `<Name>Reaction`, the configuration `<Name>ReactionConfig`
  (`ProfilerReactionFactory`, `ProfilerReaction`, `ProfilerReactionConfig` in
  `profiler/`).

## The types you implement and use

Paths are under `drasi_plugin_sdk` unless they start with another crate.
"Exactly when declared" means the SDK checks that the hook is present if and
only if the capability is declared, at definition or at construction.

### Factory and definition

| Item | Use | Required | Optional |
|---|---|---|---|
| `Factory` | Declares and constructs the kind; configuration-only | `metadata`, `configuration`, `declare`, `create` | `activation_credentials` and `owned_state_inventory`, exactly when declared |
| `FactoryMetadata::reaction(kind, &schema, completion)` | The kind's metadata: one `in` port of the graph-change schema, no capabilities | | `with_capabilities`, `with_kind_capabilities`, `with_ports`, `with_fingerprint_version` |
| `Capabilities` | What the kind's components do | | for a reaction: `binds_inputs`, `input_binding_updates`, `snapshot_inputs`, `management`, `update_modes`, `erases_owned_state`, `owned_state_inventory`, `control`, `readiness`, `primary_ports`, `port_formats`, `services` |
| `HostServices` | The Host services its components are built with | | for a reaction: `delivery_reaction`, `reaction_batching`, `output_snapshot_reads`, `activation_credentials`, `credentials`, `component_state` |
| `ServiceBindings` | The bound services, all at once, in `create` | | `output_snapshots`, `credentials`, `state` |
| `CreatedComponent`, `Component` | What `create` returns | one `Component` variant | a `PluginControlHandler` when `control` is declared |
| `PluginDefinition::new` | The plugin's factories and schemas; checks every declaration | | `with_presentation`, `with_factory_presentation`, `with_io_workers` |
| `ActivationCredentialEndpoint` | Names the endpoint activation credentials are acquired for, from the configuration | `activation_credential_context` | |
| `OwnedStateInventory` | Lists and erases the destination-side state of reactions that no longer exist | `list`, `erase` | |
| `wire::DeclareRequest` | The input to `declare` | | `unkeyed_reaction`, `delivery_reaction`, `bound`, `bound_persistence` |
| `wire::kind_lists::delivery_reaction` | The lists of a delivery reaction whose guarantee its configuration selects | | |
| `wire::CreateRequest` | The input to `create`: ID, configuration, scope, bound `inputs` | | |

### Component

| Item | Use | Required | Optional |
|---|---|---|---|
| `PluginComponent` | Identity, configuration and the six lifecycle hooks | `descriptor`, `configuration`, `initialize`, `start`, `pause`, `resume`, `stop`, `dispose` | `management` (exactly when `Capabilities::management`), `input_bindings` (exactly when `input_binding_updates`) |
| `PluginReaction` | A plain reaction's input handling | `completion` (must equal the metadata's), `handle` | `batching`, the `PluginReactionBatching` handler (exactly with `reaction_batching`), `snapshot_reader` (exactly for the ports in `snapshot_inputs`) |
| `contracts::DeliveryHandler` | An external delivery reaction's per-operation handler | `handle(DeliveryItem)` | `delivery_guarantee` (default `ExactlyOnce`) |
| `PluginTransactionalDeliveryReaction` | A transactional delivery reaction's per-operation handler | `handle(item, &HostTransactionContext)` | |
| `contracts::SnapshotReader` | Takes an input's starting state | `replace_snapshot` | `complete_starting_state` (default does nothing) |
| `PluginManagement` | Live assessment and in-place or restart updates | `assess`, `apply` | |
| `PluginInputBindings` | Receives the current bindings without a rebuild | `bind_inputs` | |

### Lifecycle and update helpers

| Item | Use |
|---|---|
| `lifecycle::{InitializeContext, StartContext, PauseContext, ResumeContext, StopContext, DisposeContext, ApplyContext}` | Each hook's operation scope: `cancellation()`, `deadline()`, `scope().run(...)`; `StartContext::take_credentials`; `StopContext::mode`; `DisposeContext::{reason, intent, erases_owned_state, attempt}`; `ApplyContext::boundary` |
| `lifecycle::{LifecycleError, LifecycleResult, nothing_to_do, unsupported}` | Hook results: `LifecycleError::{retryable, terminal, cancelled, unsupported}`. An unclassified `anyhow::Error` converts to a terminal error unless its chain carries a kind |
| `passive_lifecycle!(hooks...)` | Implements the named hooks as `nothing_to_do()` inside an `#[async_trait]` impl |
| `lifecycle::ActivationScope` (`StartContext::activation_scope`) | Owns one activation's workers: `spawn`, `gate`, `pause`, `resume`, `stop` |
| `lifecycle::{PauseControl, PauseGate}` | Gates workers you own yourself |
| `contracts::runtime::workers` | `spawn_component_worker`, `own_component_worker`, `spawn_owned_component_worker`, `join_owned_worker`, `join_owned_worker_gracefully`, `WorkerCleanupError` |
| `update_planning::{BoundaryPlanner, ensure_same_component, configurations, inputs_changed, confirm_update, ensure_plan_boundary, instance_boundary}` | Field-by-field assessment and the checks `apply` makes |
| `lifecycle::{Assessment, ApplyError, UpdateBoundary}` | `Assessment::{supported, unsupported}`; `ApplyError::{Refused, Failed, Damaged}` |

### Input, failures and configuration

| Item | Use |
|---|---|
| `contracts::{InputEnvelope, InputBinding}` | One input; one bound incoming edge |
| `contracts::{GraphChangeBatch, ReactionOutputs, ReactionOutput, ChangeNotification, ChangeRoute}` | The one decoder (`GraphChangeBatch::from_envelope`), the bound outputs and their aliases (`ReactionOutputs::from_inputs`), and one projected change |
| `contracts::{ReactionCompletion, ReactionBatching, DeliveryItem, DeliveryGuarantee}` | Completion, batch limits, one delivery operation, the input guarantee |
| `contracts::{DeliveryFailure, DeliveryFailureClass, delivery_failure_class, PermanentFailurePolicy}` | Delivery-failure classes and the declared policy |
| `contracts::{ConfigurationRefusal, RefusesSetting}` | A refusal that names its setting (`ConfigurationRefusal::ensure`, `at_setting`, `within`) |
| `contracts::{KindCapabilities, Claim, Capability, IdentityGrade, InstanceDeclaration, ComponentDescription}` | The kind's lists and an instance's declaration |
| `config::{Schema, Field, ValueType}`, `contracts::ChangeClass` | The published configuration; `Field::on_permanent_failure()`, `Field::secret`, `Field::change`, `Field::derived`, `Field::default`, `default_description` |
| `contracts::SecretString` | A secret value whose `Debug` is redacted |
| `contracts::runtime::reconnect::parse_retry_after` | Parses a `Retry-After` value |
| `settings::check` | Keeps the generated settings structs (`src/settings.rs`) current (`log/src/tests.rs` `the_settings_structs_are_current`) |

### Shared crates

| Crate | What reactions take from it |
|---|---|
| `drasi-template-common` | `Templates`, `ParameterTemplate`, `change_context`, `routing::{select, validate_routes}`: the one template engine and routing rule ([semantics](../template-common/README.md)) |
| `drasi-reaction-common` | `TemplateSpec<E>`, `RouteTemplates<E>`, `OperationType`: strict route configuration with a reaction's own extension |
| `drasi-network-common` | `config::{delivery_id, DELIVERY_ID_HEADER, SecretString}`, `outcome::InputOutcome`, `batching::AdaptivePolicy`, `gate::RequestGate`, `server`, `client_tls` ([network plugins](../network-common/NETWORK.md)) |
| `drasi-storedproc-common` | `StoredProcBackend`, `StoredProcReactionFactory`, `StoredProcReaction`, `driver::Session`: the stored-procedure reaction, implemented once |

## The factory

A factory is pure and constant: `metadata` and `configuration` return the
same value every time, and neither `declare` nor `create` performs I/O,
starts work or reads external state.

- **`metadata`** starts from `FactoryMetadata::reaction(KIND,
  &Config::definition(), completion)` and adds capabilities and the kind's
  lists (`http/src/lib.rs` `HttpReactionFactory::metadata`). Its schema is
  the same `Schema` that `configuration` returns.
- **`configuration`** returns the published schema
  ([Configuration](#configuration)).
- **`declare`** parses the configuration as `create` does, applies every rule
  `create` applies, and returns the instance's declaration
  ([Declaration](#declaration-claims-refusals-and-fingerprints)).
- **`create`** parses the configuration again, resolves its bindings, and
  returns the component with the descriptor
  `self.metadata().descriptor(request.id.clone())?`. Templates, routes,
  header values, TLS material and every other derived value are compiled and
  checked here, so a bad configuration is refused before the object exists.
  It reads only the services `ServiceBindings` carries, opens nothing and
  spawns nothing (`log/src/lib.rs` `LogReactionFactory::create`).
- A factory that declares `HostServices::activation_credentials` returns its
  `ActivationCredentialEndpoint` from `Factory::activation_credentials`
  (`storedproc-common/src/reaction.rs`). One that declares
  `Capabilities::owned_state_inventory` returns its `OwnedStateInventory`
  from `Factory::owned_state_inventory`
  ([Owned state](#owned-state-and-erasure)). `PluginDefinition::new` refuses
  a library where either differs from the declaration.

A factory that binds its inputs (`Capabilities::binds_inputs`) receives the
graph's incoming edges in `CreateRequest::inputs` and in
`DeclareRequest::request.inputs`. The graph builds it only once every
incoming output has a declared stream, and builds it again when the edges
change. A reaction that keys anything on its inputs (routes, aliases, the
stream it sends) declares `binds_inputs` and resolves them with
`ReactionOutputs::from_inputs` in both `declare` and `create`. A reaction
that instead declares `input_binding_updates` receives the current edges
through `PluginInputBindings::bind_inputs` before start and before
processing, may receive the same edges again, and is not rebuilt; no
reaction in this directory does, and `components/testing/src/results_view.rs`
shows it.

## Configuration

- The configuration is one `#[derive(Deserialize, Serialize)]` type with
  `#[serde(rename_all = "camelCase", deny_unknown_fields)]`, and every nested
  type has `deny_unknown_fields` (a type flattened into its parent relies on
  the parent's). There are no snake_case aliases. `drasi-reaction-common`'s
  route types are strict for you.
- It has a `parse(serde_json::Value) -> anyhow::Result<Self>` used by both
  `declare` and `create`, which deserializes and then checks every rule the
  schema cannot express, each with a `ConfigurationRefusal` naming its
  setting (`profiler/src/config.rs` `ProfilerReactionConfig::parse`).
- The published schema (`definition() -> Schema`) is built from `Field`s
  with lowerCamelCase keys, a description for every field (the definition is
  refused otherwise) and a type, and is kept beside the type it describes.
  Each published default calls the same default function as the serde
  attribute (`#[serde(default = "window_size")]` and
  `.default(window_size())` in `profiler/src/config.rs`); a computed default
  publishes `default_description` instead of a literal.
- Every reaction publishes `Field::on_permanent_failure()` and parses it into
  a `PermanentFailurePolicy` field with `#[serde(default)]`.
- Every field carries an explicit change class (`Field::change`):
  - `Live`: the live component applies the change in place at a Pause. Only
    a kind that declares `ComponentUpdateMode::InPlace` marks a field `Live`.
  - `Runtime`: the component is built again and keeps its state; its
    management may lower that to a Stop boundary.
  - `State`: the state the reaction keeps no longer applies, for example the
    setting that locates its destination cursor rows
    (`storedproc-common/src/settings.rs` `shared_change`). An unmarked field
    counts as `State`, but mark it explicitly.
  The marks give the fingerprints the Host plans every change from, so a
  wrong mark is a wrong plan. A reaction that keeps no state still marks
  every field, and marks a field its live object cannot take `Runtime`
  (`capture/src/config.rs`).
- A setting keyed by input label (template `routes`) takes the
  `ConfigurationConstraint::input_label_keys` constraint (or the
  `x-drasi-keys: inputLabels` keyword on a nested object), so a definition
  whose key selects no input is refused before anything is committed
  (`sse/src/config.rs`, `http/src/config.rs`).
- The alias map `outputs` is the derived `inputLabels` setting: declare it
  with `ConfigurationConstraint::output_aliases()`. DrasiLib fills it from
  the labels (`as`) of the graph definition's inputs and refuses a
  definition that writes it. Its field description and `CONFIGURATION.md`
  say so, and the documented examples leave it out (`http/src/config.rs`,
  `http/CONFIGURATION.md`).
- Any other setting DrasiLib fills from the graph is `Field::derived` and is
  never written by an author.
- Each secret field is marked `Field::secret()`; mark the field, never the
  object that contains it. Hold a secret in `SecretString`, so `Debug` never
  prints it, and expose it only where it is sent (`http/src/component.rs`
  `Live::new`).
- `PluginComponent::configuration` returns exactly the configuration the
  object runs with, including after an applied update; constructing again
  from it gives the same configuration.
- A reaction may publish generated settings structs for DrasiLib's builder:
  `pub mod settings;` and a test that calls `settings::check` (`log/`).

## Declaration: claims, refusals and fingerprints

`Factory::declare` is the kind's only answer to "what would this instance
be". DrasiLib asks it before it commits a change that adds or updates the
reaction; the Host asks it again at every build, after checking the
schema. It is pure: no I/O, no construction.

- **Refusals.** `declare` runs `create`'s parsing and checks, minus
  construction, and refuses with a `ConfigurationRefusal` naming the setting
  at fault: `RefusesSetting::at_setting("outputs")` on the alias resolution,
  `at_setting("routes")` on route validation (`log/src/lib.rs`
  `LogReactionFactory::declare`). A secret's value arrives as a placeholder
  (`DeclareRequest::unresolved`), so no rule depends on it and a rule about a
  secret setting names that setting.
- **The declaration.** Start from the SDK helper for the shape:
  - `request.unkeyed_reaction(policy)` for a reaction that does not key
    delivery on producer identity (`capture/src/lib.rs`);
  - `request.delivery_reaction(guarantee, policy)` for a delivery reaction,
    which requires `exactlyOnceDelivery` (exactly once) or a volatile
    `outputIdentity` (at least once) of every input
    (`http/src/lib.rs` `HttpDeliveryReactionFactory::declare`);
  - for anything else, build `InstanceDeclaration::new(ComponentDescription
    ::undeclared().with_permanent_failure(policy))` and add claims.
  Every declaration carries the parsed `onPermanentFailure`. A reaction that
  offers `atLeastOnce` reads its own `deliveryGuarantee` setting.
- **Claims.** Claim exactly what the configured instance does:
  - A reaction that keys delivery on producer identity requires it of its
    inputs: `exactlyOnceDelivery` or a volatile `outputIdentity`.
  - A reaction that commits each effect with its own receipt in the
    destination provides `exactlyOnceDelivery` at the component (the
    stored-procedure reactions under `exactlyOnce`).
  - A reaction whose own state survives a restart provides `persistence`.
    A delivery reaction's
    progress belongs to its `delivery` slot, so it does not.
  - A reaction that keeps state outside the graph named after its component
    ID (destination cursor rows) requires
    `stableComponentIds`.
  - A reaction with a bound identity requires `identity`
    (`DeclareRequest::bound("identity")`).
  - Never claim a storage service, `secrets`, or anything the Host adds: the
    Host adds `persistence` of the `delivery` slot for a delivery reaction and
    the storage service it uses of each slot it serves a Host service from
    (`keyValueState` of `delivery`, `state` and `input_progress`).
- **Lists.** Publish the kind's four lists with
  `FactoryMetadata::with_kind_capabilities`: what every instance provides and
  requires, and what an instance may provide or require
  (`storedproc-common/src/reaction.rs` `kind_capabilities`). A claim outside
  the lists is a plugin defect, refused when it is declared.
- **Fingerprints.** Leave them out; the SDK computes them from the change
  marks. Derived settings and secrets never enter them. Raise
  `with_fingerprint_version` only when the meaning of the fingerprints
  changes; that is a state change of every instance.
- **Starting state.** A reaction with a snapshot input whose configuration
  wants none declares it with
  `ComponentDescription::with_upstream_initial_state(false)`.

## Lifecycle

The Host owns the sequence; the SDK refuses an invalid one before plugin
code runs (for example Dispose of a running object). Within an activation
the Host calls `handle` (or the delivery runner calls `DeliveryHandler::handle`)
one input at a time, never concurrently with a lifecycle hook. It cancels an
in-flight call by dropping its future.

| Step | What the Host does around it | What the reaction does | What it never does |
|---|---|---|---|
| `Factory::declare` | Checks the schema, then asks before committing a change and at every build | Parses, applies its rules, returns its claims | I/O, construction |
| `Factory::create` | Binds the declared services, supplies the inputs when `binds_inputs` | Parses, resolves bindings, compiles templates and routes, builds the object | Opens connections, binds listeners, spawns work |
| `initialize` | Called once, before the first Start | Checks a local prerequisite the configuration cannot show and that needs no connection; most reactions have none and use `passive_lifecycle!(initialize)` (`capture/src/component.rs`) | Connects, binds, starts workers; a failure retires the object: only `Dispose(InitializationFailure, Preserve)` follows |
| `start` | Starts an activation; may hand activation credentials and the starting state of snapshot inputs | Refuses a Start while started; returns `LifecycleError::cancelled()` when already cancelled; bounds every connect, bind and readiness wait by `ctx.scope().run(...)`; builds clients lazily; spawns owned workers | Uses a configuration timeout as the start budget; leaves anything running after a failed or cancelled Start; persists credentials |
| `handle` / `handle_batch` | Delivers the next input or batch; retries a failure in place | Delivers, and returns `Ok` only when its declared completion is met | Holds state outside its future that a dropped call would corrupt; latches a failure that blocks the retry |
| `pause` | Stops calling `handle` and lets the in-flight call settle first | Gates every worker it owns, or returns `unsupported` | Returns success while a worker still delivers |
| `resume` | Ends a completed Pause | Reopens exactly what Pause closed | |
| `stop` | Settles or drops the in-flight call first | Ends the activation: `Drain` finishes in-flight work within `ctx.deadline()`, `Abort` cancels promptly; joins its workers; releases connections; keeps what the next Start needs | Reports an earlier delivery failure or an already reported worker panic as a Stop failure |
| `dispose` | Only after a completed Stop; retries a failure with the same reason and intent | Under `StateIntent::Erase`, removes the state it owns, idempotently; under `Preserve`, keeps it | Erases borrowed or shared state |

The rules behind the table:

- **Start.** Refuse a Start while already started (the conformance kit
  checks it). Check `ctx.cancellation()` first (`http/src/component.rs`
  `HttpReaction::start`). Connect lazily: a destination that is down is a
  delivery failure, not a Start failure, unless the configuration asks for a
  connection at Start (`requireConnectedAtStart` in `grpc/src/component.rs`
  `Connection::open`, which makes one attempt within the Start scope and
  fails retryably). A failed or cancelled Start leaves nothing running, and
  the object starts again after Stop. Take activation credentials with
  `StartContext::take_credentials` and never store them beyond the
  activation.
- **Handle.** Refuse input while not started. A failure leaves the reaction
  able to take the same input again in the same activation, with no Stop and
  Start; a reaction that cannot (its link state is lost) returns a terminal
  `LifecycleError` instead, and the graph fails the node. Because a dropped
  call may stop at any await, keep the object consistent at every await: the
  capture reaction cuts a partially written frame back before the next write
  (`capture/src/component.rs` `Output::write_frame`).
- **Pause.** A reaction with no worker of its own is Host-driven: Pause
  succeeds, because the Host calls no `handle` while paused and settles the
  in-flight one before Pause returns. It may record the boundary for
  `apply` (`http/src/component.rs` `HttpReaction::pause`). A reaction with
  workers gates them:
  - a worker spawned through `ActivationScope` takes `scope.gate()` and waits
    with `gate.wait_running().await` where it holds no open unit of work;
    `ActivationScope::pause` returns once every gate has acknowledged, and an
    expired or cancelled Pause is withdrawn (`profiler/src/component.rs`
    `ProfilerReaction::start_activation`);
  - a worker you own yourself takes a `PauseGate` from your own
    `PauseControl`, or observes a flag the Pause sets when it has nothing to
    settle;
  - a listener uses `RequestGate` ([Server-style reactions](#server-style-reactions)).
  A reaction that cannot settle its own work returns
  `lifecycle::unsupported(...)`.
- **Stop.** Join every worker within the hook's deadline:
  `join_owned_worker_gracefully` for a server or work that must drain,
  `join_owned_worker` to abort at the timeout. On expiry, return a retryable
  error and keep ownership, so a later Stop completes the cleanup
  (`WorkerCleanupError::TimedOut` classifies as transient). A worker reports
  its own failure when it happens (it logs it, and the panic of a worker
  spawned with `spawn_component_worker` or `spawn_owned_component_worker`
  reaches the SDK at once), so Stop logs a failure it joins at debug level
  and succeeds (`sse/src/component.rs` `SseReaction::stop`).
  `ActivationScope` does the same for its workers: `spawn` keeps the
  component's telemetry scope and reports a panic, or an error a worker
  returns before Stop begins, when it happens, and `ActivationScope::stop`
  logs those at debug and succeeds; only an error returned while stopping,
  or a worker still running at the deadline, fails Stop. Stop before Start
  succeeds.
- **Dispose.** Implement both intents. `Erase` arrives on every deletion,
  and on the replacement of a reset when the kind cannot rebuild its state;
  a reaction that owns nothing completes it as a no-op
  ([Owned state](#owned-state-and-erasure)).

## Input: decoding, outputs and templates

The [reaction input contract](REACTION-INPUT.md) is normative for what a
reaction receives and states. In code:

- Decode with `GraphChangeBatch::from_envelope`, the one decoder; it fails
  clearly on anything that is not graph data. A reaction that carries the
  envelope unchanged needs no decoding (the capture reaction).
- Resolve the bound outputs once with `ReactionOutputs::from_inputs(inputs,
  &config.outputs)` and find an input's output with
  `ReactionOutputs::output_for(stream)`. An input on a stream that is not a
  bound edge is an error, never a guess (`log/src/component.rs`
  `LogReaction::lines`).
- Project each change truthfully, as the contract states. Protocol bodies,
  headers and metadata carry the real `component` and `port` of the output
  as well as its alias.
- Render templates only with `drasi-template-common`: `Templates` for text
  and `ParameterTemplate` for parameter-bound SQL, compiled at construction,
  with the shared helper set, strict rendering, no escaping and
  `change_context(notification)` as the context
  (`http/src/render.rs`, `storedproc-common/src/commands.rs`). Never build a
  Handlebars registry of your own.
- Choose a route only with `drasi_template_common::routing::select` and check
  routes against the bound aliases with `routing::validate_routes`, so every
  accepted route can fire (`http/src/component.rs` `HttpReaction::spec`).
- A template that fails to render is a per-change failure of that input
  under the reaction's failure rules ([Delivery failures](#delivery-failures));
  it never falls back silently to another body. A reaction that offers a
  fallback publishes it as a setting and logs each use (the log reaction's
  render policy, `log/src/render.rs`).

## Delivery profile

Each reaction declares exactly one profile: its `ReactionCompletion` and,
for a delivery reaction, its `DeliveryReactionMode`. `completion()` returns
the same value the metadata declares; the SDK checks it at construction.

| Profile | `handle` returns `Ok` when | What can repeat or be lost | Example |
|---|---|---|---|
| `Accepted` | The input is in a local volatile buffer | Nothing is kept for subscribers that are not connected; a crash loses what is buffered | SSE |
| `Handled` | The destination completed the effect | A crash before the Host records completion repeats the input, and a multi-change input repeats its completed changes | HTTP, gRPC, log, capture |
| `External` delivery | The destination completed one operation | Exactly-once input: the Host records the input first and advances only the completed operation prefix, so only the operation in flight can repeat. At-least-once input: the Host keeps no ledger, and the reaction's destination cursor removes a redelivery | stored-procedure, `http-delivery`, `grpc-delivery` |
| `Transactional` delivery | The operation's writes and completion committed in the Host's transaction | Nothing; it supports only `onPermanentFailure: stall` | host-sdk fixture |

Never report completion on a weaker signal than the profile states: an HTTP
`202 Accepted` is not `Handled` unless it is configured as success, and a
write that is not flushed is not handled. A `Handled` plain reaction gets an
`input_progress` slot, through which the Host keeps its input progress; a
reaction never keeps it itself.

## Delivery failures

Every reaction uses the graph's one delivery-failure model. A reaction never
decides by itself to retry an input later, skip it or stall on it: it
classifies why `handle` failed and the graph acts on the class.

### Classify

Carry a `DeliveryFailure` in the error `handle` returns; it crosses the plugin
ABI with the error. An error without one is transient.

| Class | Meaning | Examples |
|---|---|---|
| `DeliveryFailure::transient(e)` | The same input may be delivered later | Connection refused, timeouts, HTTP 5xx/408/409/425/429, gRPC `UNAVAILABLE`, `RESOURCE_EXHAUSTED`, `ABORTED`, database deadlocks and lost connections |
| `DeliveryFailure::transient_after(e, delay)` | As above, not before `delay` | HTTP `Retry-After` (`http/src/transport.rs`), gRPC `grpc-retry-pushback-ms` (`grpc/src/transport.rs` `requested_delay`) |
| `DeliveryFailure::permanent(e)` | This input can never be delivered | Other HTTP 4xx, other gRPC codes, gRPC `success=false`, a template that fails to render, a change larger than the request limit, a procedure rejection, a cursor rejection |
| `DeliveryFailure::skipped(e)` | A delivery reaction declaring `skip` has recorded the operation as skipped with its own progress, atomically | Delivery reactions only ([Delivery reactions](#delivery-reactions)) |

Classify by status code, `tonic::Code`, SQLSTATE or error kind, never by
message text (`grpc/src/transport.rs` `classify`). A reaction whose activation
cannot deliver again until it is restarted returns a terminal
`LifecycleError` instead, and the graph fails the node.

### Transient: retried in place

The graph keeps the input unacknowledged and delivers the same input again
with bounded exponential backoff and jitter (200 ms doubling to 30 s), no
sooner than a retry-after hint (honoured up to 10 minutes). It never skips
the input and never retries without a delay. Stop and Pause end the wait at
once: the input stays on the node and is delivered after Resume, or is
released unacknowledged on Stop. While it retries, the node stays `Running`,
its health is `Degraded` and its failure is the last error; both clear when
the input is delivered.

### Permanent: the declared policy

Every reaction has the setting `onPermanentFailure` and declares its value
([Declaration](#declaration-claims-refusals-and-fingerprints)). Because the
graph reads it from the declaration it captured at construction, a change
rebuilds the reaction.

| Value | Behaviour |
|---|---|
| `stall` (default) | The node records a terminal `Processing` failure and delivers nothing more until an operator acts (fixes the destination or configuration and restarts, or changes the policy) |
| `skip` | The graph logs the input, acknowledges it, counts it in `ObservedComponent::skipped_inputs` and continues |

When a multi-input batch fails permanently, the graph delivers those inputs
one at a time, so only the input that can never be delivered is stalled on or
skipped. A reaction that delivers each change of an input as its own request
uses `drasi_network_common::outcome::InputOutcome`: under `skip` it still
delivers the input's other changes, then reports the input as permanently
failed (`http/src/component.rs` `HttpReaction::process`).

### One attempt per request

A reaction makes one delivery attempt for each request and returns the
failure classified; it never retries a request itself, because the graph
owns retries. Opening a new connection once, because a reused idle one was
already closed before the request began, is not a retry. Rebuild a client
whose connection failed, so the graph's next attempt does not reuse it
(`grpc/src/component.rs` `Connection::send`).

### Idempotency

Send a stable delivery identity with every remote request:
`x-drasi-delivery-id` (`DELIVERY_ID_HEADER`), built by
`drasi_network_common::config::delivery_id(first, last)`. It is made from
the producer's output, incarnation, logical sequence and change ordinal, so
retries and replays carry the same identity, and it contains no transport or
configuration identity. Split requests the same way on every attempt, so a
retry sends the same requests with the same identities (`http/src/component.rs`
`HttpReaction::handle_batch`). A delivery reaction sends the identity the
Host gives it instead: `DeliveryItem::batch_identity` with a request that
carries a whole batch (`http/src/delivery.rs`), or `DeliveryItem::id` with a
request that carries one operation (`grpc/src/delivery.rs`).

## Delivery reactions

A delivery reaction lets the Host's `DeliveryRunner` hand it one operation
at a time and keep its progress in the store bound to its `delivery` slot.
On top of the rules above:

- `DeliveryHandler::handle` returns `Ok` only after the destination completed
  that one operation; the runner records the completion. It makes one
  attempt; the graph retries a failed delivery in place.
- An at-least-once delivery reaction returns its configured guarantee from
  `DeliveryHandler::delivery_guarantee` and keeps a destination cursor that
  treats a new producer epoch as a fresh cursor and never matches
  exactly-once rows to at-least-once items (`storedproc-common/src/cursor.rs`).
- **Skip.** Under `onPermanentFailure: skip`, the reaction settles an
  operation that can never be delivered itself, because the graph cannot
  advance its progress: it records the operation with its destination
  progress in one atomic step and returns `DeliveryFailure::skipped`. The
  stored-procedure reactions write a dead-letter row in the transaction that
  advances the cursor (`storedproc-common/src/driver.rs`); `http-delivery`
  and `grpc-delivery` have only the runner's ledger and return `skipped`
  directly (`grpc/src/delivery.rs` `GrpcDeliveryReaction::handle`). The Host
  then passes the operation as completed, delivers the input's other
  operations and reports the input as permanently failed. The Host fails the
  node for a `skipped` from a reaction declaring `stall`, and for an
  unsettled permanent failure under `skip` (a cursor rejection).
- A transactional delivery reaction writes only through the
  `HostTransactionContext` it receives: no workers, no external effects, no
  commit of its own, no state on the handler that the commit depends on.

## Host-collected batches

A plain reaction that delivers many inputs in one request declares
`HostServices::reaction_batching` and returns its `PluginReactionBatching`
handler from `PluginReaction::batching`. The handler's `policy` returns the
limits (`None` takes inputs one at a time); the Host reads it before every
collection and calls the handler's `handle_batch` with the inputs it
collected.

- Return the handler exactly when `reaction_batching` is declared; the SDK
  refuses a reaction whose handler differs from the declaration when it is
  constructed.
- Return limits within `ReactionBatching`'s bounds.
- Accept any nonempty batch up to `ReactionBatching::MAX_INPUTS`, including
  one collected under earlier limits, and split it only at limits that do not
  change between attempts, so a retry sends the same requests
  (`http/src/component.rs` `HttpReaction::handle_batch`, with
  `drasi_network_common::batching::AdaptivePolicy`).

## Starting state

A reaction that keeps its inputs' current contents (a view, a cache) lists
those inputs in
`Capabilities::snapshot_inputs` and returns a `SnapshotReader` for each from
`PluginReaction::snapshot_reader`. The graph then connects each such input to
its producers' current contents: at each Start the Host passes that state to
`replace_snapshot` and ends it with `complete_starting_state` (also when the
producers gave none), then delivers the changes after it, with no gap and no
duplicate. `snapshot_reader` performs no I/O and returns a reader exactly for
the declared ports (`components/testing/src/results_view.rs`).

A reaction that declares none receives changes only; it may read a current
output on demand through `output_snapshot_reads` ([Declared services](#declared-services)).

## Declared services

A reaction declares each Host service once, in `Capabilities::services`, and
`Factory::create` receives every bound one together in `ServiceBindings`.
Only contradictory declarations are refused: a delivery reaction cannot
also declare Host-collected batches.

| Service | Declare | Bound as | Use | Example |
|---|---|---|---|---|
| Delivery | `delivery_reaction: Some(mode)` | the Host's delivery runner; always bound | [Delivery reactions](#delivery-reactions) | stored-procedure reactions |
| Batching | `reaction_batching: true` | `PluginReactionBatching` (`policy`, `handle_batch`) | [Host-collected batches](#host-collected-batches) | HTTP, gRPC |
| Output snapshot reads | `output_snapshot_reads: true` | `ServiceBindings::output_snapshots` (optional) | Reads a committed snapshot of an allowed output on demand; returns a typed error, never an empty snapshot | `sse/src/component.rs` `snapshot_response` |
| Activation credentials | `activation_credentials: true` and `Factory::activation_credentials` | `StartContext::take_credentials` | Credentials for one activation from the bound identity | `storedproc-common/src/reaction.rs` |
| On-demand credentials | `credentials: true` | `ServiceBindings::credentials` | Requests credentials between Start and Stop, for example to refresh a token | none in this directory; `components/host-sdk/tests/fixtures/activation_credentials_fixture.rs` |
| Component state | `component_state: true` | `ServiceBindings::state` | Durable key-value application data (remote task IDs) in the store bound to the `state` slot, erased by the Host on an erasing disposal. Never delivery progress, which the Host owns | none in this directory; `components/host-sdk/tests/component_state.rs` |

## Owned state and erasure

A reaction owns state when it keeps something outside the Host that only it
removes: destination cursor and dead-letter rows, a sender mapping file.

- Declare `Capabilities::erases_owned_state` exactly when the reaction owns
  such state, and remove it under `Dispose` with `StateIntent::Erase`:
  exactly that state, never borrowed or shared state, idempotently ("already
  gone" is success), within the hook's cancellation and deadline
  (`storedproc-common/src/reaction.rs` `StoredProcReaction::dispose`).
- A reaction that owns nothing declares nothing and completes an `Erase` as a
  no-op.
- State named after the component ID may be offered to orphan pruning:
  declare `Capabilities::owned_state_inventory` (it requires
  `erases_owned_state`) and implement `OwnedStateInventory`. `list` reaches
  the external system with a live component's settings, never returns a live
  owner's state, and lists only candidates that hold state; `erase` reuses
  the erasing Dispose's code (`storedproc-common/src/reaction.rs`
  `impl OwnedStateInventory for StoredProcReactionFactory`).
- A setting that says where the owned state lives cannot change in place
  ([Management](#management)).

## Management

The Host plans every change from the fingerprints: a state change rebuilds
the reaction and resets its state, a runtime change rebuilds it with its
state kept, and any other change keeps the object. A reaction that can take
some changes on the live object declares `Capabilities::management: true`
with the boundaries it can apply in `update_modes` (`InPlace`, `Restart`;
`Recreate` is always possible and never listed) and returns its
`PluginManagement` from `PluginComponent::management`.

- **`assess`** is side-effect free. It checks `ensure_same_component`, parses
  both configurations, validates the proposed one against the proposed
  inputs as `create` would, and classifies every field with
  `BoundaryPlanner`, taking the strongest boundary among the changed fields
  (`http/src/component.rs` `plan`, `assess`). It may only lower the
  boundary the fingerprints give. Classify by the weakest safe boundary:
  - **Pause (in place):** anything read per delivery: templates, routes,
    headers or metadata, credentials sent per request, timeouts, log level,
    and batching limits.
  - **Stop (restart):** the endpoint, listener address, TLS material,
    connection and login settings.
  - **Replace:** output aliases, a profile change, `onPermanentFailure`, and
    a change of the bound inputs of a reaction that binds them at
    construction (`update_planning::inputs_changed`).
  - **Unsupported** (`Assessment::unsupported`): a setting that says where
    the reaction's owned state lives (the stored-procedure reactions'
    `host`, `port`, `database`, `progressTable` and graph identity,
    `storedproc-common/src/update.rs`). The operator removes the reaction and
    adds a new one.
- **`apply`**, before it changes anything, confirms that the request's current
  configuration is the object's and that a fresh assessment gives the
  accepted plan (`update_planning::confirm_update`), that the boundary is at
  least the plan's (`ensure_plan_boundary`) and that the object is at that
  boundary (`instance_boundary`: an in-place update needs a completed Pause,
  a restart update a stopped object). It builds everything new first and
  swaps it in as a whole, so `ApplyError::Refused` or `Failed` leaves the
  object unchanged (`http/src/component.rs` `PluginManagement for
  HttpReaction`). Use `Damaged` only when the object can no longer be used.
- The classification in `assess` agrees with the change marks: a `Live`
  field is a Pause, a `Runtime` field a Stop or Replace, a `State` field a
  Replace or unsupported.

## Server-style reactions

A reaction that serves clients (SSE) uses the shared listener
`drasi_network_common::server` and the listener security settings
(`ListenerSettings`):

- bind `127.0.0.1` by default;
- refuse a non-loopback address without a bearer token unless
  `allowUnauthenticated: true` is set;
- configurable CORS origins, none by default;
- a connection cap, a subscriber cap and a header-read timeout;
- optional TLS and mutual TLS;
- a pause gate: `drasi_network_common::gate::RequestGate` refuses new
  subscriptions and snapshot reads while paused and lets those in flight
  settle before Pause returns; connected subscribers stay connected and get
  only keep-alives (`sse/src/component.rs` `SseReaction::pause`).

The listener runs as an owned component worker, started in `start` and
joined in `stop` ([Lifecycle](#lifecycle)).

## Operator output and diagnostics

- Write diagnostics with the `log` facade, `drasi_plugin_sdk::log`. A loaded
  library receives the Host's logger through the ABI's logging extension;
  linked, the plugin shares the Host's facade. Never install a logger and
  never print diagnostics to stdout or stderr.
- Log once, at the layer that decides. Records made in a hook or an owned
  worker carry the component through its telemetry scope, so their text
  does not repeat the component ID; a record made outside it (a request task,
  a `Drop`) names the component. Levels: `error` when the component failed
  and needs action, `warn` when it is degraded but continues, `info` for a
  lifecycle transition, `debug` for a fact already reported. Log per-request
  rejections at debug level.
- The Host records delivery attempts, retries, skips and the node's health;
  the reaction does not repeat them.
- A reaction whose output is a standard stream (the log reaction's `stdout`
  and `stderr` outputs) writes from a dedicated thread, so a blocked stream
  never blocks the async runtime (`log/src/output.rs` `StreamWriter`).

## Code

- No panics in library code: no `unwrap`, `expect`, `panic!` or
  `unreachable!` on a path a Host call can reach. An `expect` that guards a
  true invariant carries an item-level `#[allow(clippy::expect_used)]` and an
  `// INVARIANT:` comment; a constant such as `NonZeroUsize::new(N)` is
  evaluated in `const { … }` (`capture/src/component.rs`
  `CAPTURE_ENVELOPE_LIMIT`).
- Every `unsafe` block or impl starts with a `// SAFETY:` comment; a reaction
  normally has none.
- Take locks through `drasi_contracts::sync` (`lock_checked`, `read_checked`,
  `write_checked`; `*_recover` only where the guarded data stays consistent).
- Return typed, classified errors and keep their causes; never match on
  error text.
- Comments say why, not what; a hook's doc comment says what the reaction
  does at that point when it is not obvious.

## Tests

Each reaction crate tests its declaration, its lifecycle through the
conformance kit, and, with tests of its own, every rule the kit cannot
check: its destination protocol, its security boundaries and its delivery
profile's duplicate behaviour. This section is the complete list.

### Declaration tests

Test the kind's lists, the claims of each configuration, each refusal's
setting and every field's change class with the shared support in
[`testing/declaration.rs`](testing/declaration.rs), which a crate includes
as a test module (`#[path = "../../../testing/declaration.rs"] mod support;`):

- `Kind::of(plugin(), &Factory)` loads the plugin as a Host does and checks
  its lists; `with_inputs` binds every request to the given edges.
- `assert_lists`, `assert_claims` and `assert_refused` check the four lists,
  an instance's claims and the setting a refusal names.
- `assert_changes` checks that every published field has an explicit class
  that moves the fingerprints as it says, and that only a kind with an
  in-place boundary has a `Live` field (`http/src/tests/declaration.rs`).
- A kind with the alias map calls `assert_outputs_are_the_input_labels`,
  which checks that `outputs` is published and described as the derived
  `inputLabels` setting.

### The conformance kit

Every plain reaction runs `ReactionConformance` from `drasi-plugin-sdk`
(feature `test-support`) on a linked factory. The reference is
`drasi-reaction-http` (`http/src/tests/reaction.rs`).

**Construction.** The kit constructs as a Host does:

- in the graph scope `testing::host::scope()` (instance
  `conformance-instance`, graph `conformance-graph`), with the inputs given
  to `ReactionConformance::new`;
- with exactly the Host services the factory declares bound to test doubles
  (`testing::TestHost`): component state, on-demand credentials, and
  activation credentials handed to every Start and erasing Dispose.
  `TestHost::without(OptionalService::…)` leaves an optional one unbound, as
  a definition that does not ask for it does; `with_credentials` sets the
  credentials handed out (by default `UsernamePassword`
  `conformance`/`conformance-secret`). `output_snapshot_reads` is never
  bound, so a reaction with snapshot inputs tests its starting state through
  the Host.

At each construction it checks that:

- the reaction returns exactly the declared handlers: control handler,
  management, input bindings (`PluginInputBindings`, exactly with
  `input_binding_updates`), the batch handler with a valid policy (exactly
  with `reaction_batching`) and a snapshot reader for exactly the ports in
  `snapshot_inputs`;
- `completion()` is the metadata's completion;
- `configuration()` passes the published schema.

**API.**

- `ReactionConformance::new(&factory, id, inputs)?` runs against a linked
  factory; `ReactionConformance::with_target(target, id, inputs)?` against
  any `ConformanceTarget`, such as the Host SDK's `LoadedTarget`.
- `.with_host(TestHost)` binds other doubles, for example
  `TestHost::default().with_credentials(…)` or `.without(…)`.
- `.host()` returns the doubles the kit binds, so a test can read what the
  reaction did with them (`host().component_state().values()`,
  `host().credentials()`).
- `.id()` returns the reaction's component ID, for constructing the same
  component by hand beside a scenario
  (`create_reaction(&Factory, suite.id(), …)`).
- A step that does not finish within `testing::STEP_TIMEOUT` (10 seconds)
  fails with "conformance step `…` timed out".

A probe builds inputs and observes, and where it can, breaks the
destination:

```rust
use drasi_plugin_sdk::testing::{ReactionConformance, ReactionProbe};

struct Probe; // builds inputs and observes (or breaks) the destination
#[async_trait::async_trait]
impl ReactionProbe for Probe {
    fn input(&self, sequence: u64) -> anyhow::Result<InputEnvelope> { /* ... */ }
    async fn expect_delivered(&self, configuration: &serde_json::Value, count: usize) -> anyhow::Result<()> { /* ... */ }
    async fn set_available(&self, available: bool) -> anyhow::Result<bool> { /* ... */ } // default Ok(false): cannot break it
}

let suite = ReactionConformance::new(&MyFactory, "<component uuid>", inputs)?;
suite.lifecycle(config.clone(), &Probe).await?;           // start, repeated start, delivery, pause, Drain, refusal while stopped, restart, Abort, dispose
suite.cancelled_start(config.clone(), &Probe).await?;     // a pre-cancelled Start reports Cancelled, input is refused, the reaction starts after Stop
suite.retry_after_failure(config.clone(), &Probe).await?; // a failed input is transient and retries without a restart
suite.batching(batched, &Probe, 3, 1).await?;             // reaction_batching: the policy collects batches, a batch of 3 is delivered (seen as 1 delivery)
suite.dispose_matrix(config.clone()).await?;              // every DisposeReason with Preserve, and Removal and Replacement with Erase
suite.dispose_after_failed_initialize(bad).await?;        // dispose ends a failed initialization
suite.erase(config.clone()).await?;                       // an erasing dispose succeeds twice (a no-op when nothing is owned)
suite.configuration_round_trip(&[config.clone()])?;       // configuration() == constructed; defaults agree; camelCase
suite.change_matrix(&config, &cases)?;                    // the change class of each case
suite.apply(current, proposed, &Probe).await?;            // live updates at their assessed boundary
```

**Which scenarios to run.**

- Always: `lifecycle`, `cancelled_start`, `dispose_matrix` and
  `configuration_round_trip`, which needs the factory to publish its
  configuration details.
- `batching` when the reaction declares `reaction_batching`, with a
  configuration whose policy collects batches: the policy must not be
  `None`, `size` must be at least 1, and the policy's `max_inputs` at least
  `size`. `grpc/src/tests.rs` runs it with a fixed and an adaptive policy.
- `change_matrix` for the fields that matter to the plan.
- `retry_after_failure` when the probe can make the destination fail; with
  the default `set_available` (`Ok(false)`) it does nothing.
- `erase` for every reaction: an erasing dispose succeeds and is
  idempotent on retry, removing exactly what the reaction owns, and is a
  no-op for a reaction that owns nothing.
- `dispose_after_failed_initialize` when a configuration can construct and
  fail `initialize`.
- `apply` when the reaction declares management. It refuses a reaction
  without management ("reaction must export management"), an update its
  assessment does not support ("update must be supported") and a Replace
  ("Replace is not a retained-object update").

Where a scenario does not apply, the test file says why in one comment
(`log/src/tests.rs`). A check the kit cannot make stays a focused test of
its own beside the scenario: that a cancelled Start opens no file
(`capture/`) or binds no listener (`sse/`).

**Where it runs.**

- On both Tokio flavours, and against the built dynamic library through the
  Host SDK's `LoadedTarget` with `ReactionConformance::with_target`
  (`components/host-sdk/tests/plugin_conformance.rs`). A loaded run differs
  in two respects: the ABI acknowledges a repeated, already completed
  transition (a second Start) instead of refusing it, and the loaded target
  binds no Host service. `apply` and `batching` need the linked factory.
- The kit constructs only a plain reaction. A delivery reaction runs
  `change_matrix` and the declaration tests, and tests its lifecycle and
  delivery through the Host; the stored-procedure reactions run
  `storedproc-common`'s `conformance::run_protocol_table` in their live
  suites, and the shared component's Start (cancellation included) is
  tested once in `storedproc-common`. The HTTP delivery reaction's sender
  and the reference receiver are tested together in
  `components/http-delivery-receiver`.

### Tests the reaction writes itself

No kit checks these rules, so each reaction that the rule applies to tests
them in its own crate:

- **Delivery ID and idempotency key.** Every remote request carries
  `x-drasi-delivery-id` (or the delivery item's identity), and a graph
  retry of the same input carries the same one
  ([Idempotency](#idempotency); `http/src/tests/reaction.rs`
  `a_graph_retry_of_the_same_input_carries_the_same_delivery_id`, the same
  test in `grpc/src/tests.rs`).
- **The same split on every attempt.** A batch or input split into several
  requests splits the same way when retried
  ([Idempotency](#idempotency); `http/`
  `batches_split_at_max_batch_size_so_a_retry_sends_the_same_requests`).
- **`skip` settlement.** A permanent failure under `skip` is settled as the
  profile says: a plain reaction continues with the input's other changes,
  and a delivery reaction records the skip atomically with its progress and
  returns `skipped`
  ([Permanent: the declared policy](#permanent-the-declared-policy),
  [Delivery reactions](#delivery-reactions); `http/src/tests/delivery_reaction.rs`
  `a_rejected_batch_is_settled_as_skipped_only_under_skip`).
- **Template and routing rules.** Templates compile at construction and
  refuse unknown helpers; rendering is strict; routes fall back per
  operation (full alias, last dotted segment, `defaultTemplate`) and
  validation uses the same rule, so a route that selects no incoming output
  is refused ([Input: decoding, outputs and
  templates](#input-decoding-outputs-and-templates); `log/src/tests.rs`
  `routes_fall_back_per_operation_and_validation_uses_the_same_rule`,
  `sse/`, `http/`).
- **Listener security.** A server-style reaction binds loopback by default,
  refuses a non-loopback address without a token or
  `allowUnauthenticated`, and enforces its token, CORS, caps, header timeout,
  (m)TLS and the pause gate
  ([Server-style reactions](#server-style-reactions); `sse/src/tests.rs`
  `configuration_rejects_invalid_unsafe_and_unsupported_options`,
  `bearer_token_by_header_or_query_protects_events_and_snapshots`,
  `cors_is_off_by_default_and_follows_configured_origins`,
  `pause_refuses_new_subscribers_and_snapshots_and_resume_reopens`).
- **A dropped `handle`.** The object stays consistent when the Host drops
  an in-flight `handle` future, and the next input is delivered
  ([Lifecycle](#lifecycle); `http/`
  `a_dropped_in_flight_delivery_leaves_the_reaction_usable`).

Also:

- Container tests are `#[ignore]`d and discovered by CI; they cover the real
  destination.
- A test writes its files under the workspace's `target/` directory, never
  the system temporary directory.

## Documentation

Each reaction crate has:

- `README.md`: what the kinds are, the delivery profile in one sentence, and
  links to the two documents below.
- `DESIGN.md`: purpose and scope; input decoding and change projection; the
  delivery profile with its exact duplicate and loss windows; batching;
  retry and delivery-failure classification (which failures are transient
  and which permanent); the idempotency key; owned versus borrowed state;
  each hook's behaviour; the management classification; the security model;
  observability; known limitations and any departure from this standard.
- `CONFIGURATION.md`: every field (type, default, range, required, secret,
  change class and update boundary), a derived setting with the default
  `derived` and described as one an author never writes; examples of the
  `config` an author writes; the template reference
  (context keys, helpers, routing, render-failure policy) where the reaction
  renders templates; the receiver protocol where it has one; prerequisites;
  removal and erase behaviour; the kind's capabilities.
- Crate-level `//!` documentation and doc comments on public items and
  configuration fields.

## Checklist

Package and kind

- [ ] The package is `drasi-reaction-<name>` and provides only reaction kinds.
- [ ] `Cargo.toml` has `crate-type = ["lib", "cdylib"]`, a `dynamic-plugin` feature, `[package.metadata.drasi-plugin]` with `abi-version` and `name`, and `[lints] workspace = true`.
- [ ] Each kind is `<publisher>.reaction/<name>` and exported as `pub const <NAME>_KIND`.
- [ ] `lib.rs` has `PLUGIN_ID`, `plugin()` and `export_plugin!(plugin())` gated by `dynamic-plugin`.
- [ ] Of the Drasi crates, the crate depends on the SDK and shared `*-common` crates only, dev-dependencies and optional features included, and logs through `drasi_plugin_sdk::log`.
- [ ] The crate root has `#![warn(unreachable_pub)]` and the no-panic lint block.
- [ ] Modules follow the one layout: `foo.rs` beside `foo/`, no `mod.rs`, no `#[path]` in production code.
- [ ] Types are named `<Name>ReactionFactory`, `<Name>Reaction` and `<Name>ReactionConfig`.

Factory and declaration

- [ ] `metadata` and `configuration` are constant; `declare` and `create` do no I/O and start nothing.
- [ ] `create` compiles templates, routes, headers and TLS material, and uses `metadata().descriptor(id)`.
- [ ] `declare` applies every rule `create` applies, and each refusal names its setting.
- [ ] A reaction that keys anything on its inputs declares `binds_inputs` and resolves them with `ReactionOutputs::from_inputs` in `declare` and `create`.
- [ ] The declaration carries the parsed `onPermanentFailure`.
- [ ] The claims are exactly what the instance does (input identity, `exactlyOnceDelivery`, `persistence`, `stableComponentIds`, `identity`), and no storage service or Host-added claim is declared.
- [ ] The kind publishes its four lists, and every declaration stays within them.
- [ ] `activation_credentials` and `owned_state_inventory` are implemented exactly when declared.

Configuration

- [ ] Keys are lowerCamelCase at every level, every struct has `deny_unknown_fields`, and there are no aliases.
- [ ] Every field is described, and every published default comes from the parser's default function.
- [ ] `Field::on_permanent_failure()` is published.
- [ ] Every field has an explicit change class, and only a kind with an `InPlace` boundary marks a field `Live`.
- [ ] Input-label-keyed settings carry `input_label_keys` and `outputs` carries `output_aliases()`.
- [ ] `outputs` is described, in code and in `CONFIGURATION.md`, as the derived `inputLabels` setting an author never writes.
- [ ] Each secret field is marked `secret()`, held in `SecretString`, and never printed.
- [ ] `configuration()` returns the configuration the object runs with, and constructing from it round-trips.

Lifecycle

- [ ] `initialize` connects to nothing, binds nothing and starts nothing.
- [ ] `start` refuses a second Start, returns `cancelled` when already cancelled, and bounds every wait by its scope.
- [ ] Connections are lazy unless the configuration asks for one at Start.
- [ ] A failed or cancelled Start leaves nothing running and the object startable after Stop.
- [ ] Activation credentials are taken in Start and never kept beyond the activation.
- [ ] `handle` refuses input while not started.
- [ ] A failed `handle` can be retried in the same activation; a reaction that cannot deliver again returns a terminal `LifecycleError`.
- [ ] The object stays consistent when an in-flight `handle` is dropped at any await.
- [ ] `pause` gates every worker or returns `unsupported`; a Host-driven reaction succeeds.
- [ ] `resume` reopens exactly what Pause closed.
- [ ] `stop` drains within the deadline under `Drain`, cancels under `Abort`, joins its workers and returns a retryable error with ownership kept on expiry.
- [ ] `stop` does not fail for an earlier delivery failure or an already reported worker failure or panic (`ActivationScope::stop` already succeeds for them).
- [ ] Stop before Start succeeds.
- [ ] `dispose` implements both intents.

Input and delivery

- [ ] Input is decoded with `GraphChangeBatch::from_envelope` (or carried unchanged) and mapped to outputs with `ReactionOutputs`.
- [ ] Bodies, headers and metadata carry the output's real component and port.
- [ ] Templates are rendered only with `drasi-template-common`, compiled at construction, and routes chosen with `routing::select` and checked with `routing::validate_routes`.
- [ ] A render failure fails the change under the failure rules, with no silent fallback.
- [ ] The reaction declares one delivery profile, `completion()` matches the metadata, and `Ok` is returned only when the profile's completion is met.
- [ ] Every failure is classified with `DeliveryFailure` by code or kind, never by message text.
- [ ] A transient failure carries the destination's requested delay.
- [ ] The reaction makes one attempt per request and never retries itself.
- [ ] Every remote request carries `x-drasi-delivery-id` from `delivery_id`, or the delivery item's identity, and requests split the same way on every attempt.
- [ ] A reaction that sends each change as a request uses `InputOutcome` for `onPermanentFailure`.
- [ ] A delivery reaction under `skip` settles the skip atomically with its progress and returns `skipped`.
- [ ] A transactional delivery reaction writes only through the `HostTransactionContext`.
- [ ] A reaction declaring `reaction_batching` returns its `PluginReactionBatching` handler and accepts batches collected under earlier limits.
- [ ] A reaction with `snapshot_inputs` returns a `SnapshotReader` exactly for those ports.

Services, state and management

- [ ] Each Host service is declared once and used only through `ServiceBindings` or the start context.
- [ ] `erases_owned_state` is declared exactly when the reaction owns state, and `Erase` removes exactly that state, idempotently.
- [ ] An owned-state inventory lists no live owner's state and reuses the erasing Dispose's code.
- [ ] `management` is declared exactly with its `update_modes`, and `Recreate` is not listed.
- [ ] `assess` is side-effect free, validates against the proposed inputs and classifies every field with `BoundaryPlanner`, consistently with the change marks.
- [ ] `apply` confirms the update, the plan boundary and the object's boundary before changing anything, and swaps in a fully built state.
- [ ] A setting that locates owned state is unsupported as an update.

Server-style reactions

- [ ] The listener binds loopback by default, needs a token or `allowUnauthenticated` off loopback, and has CORS, caps, a header timeout and optional (m)TLS.
- [ ] Pause uses `RequestGate`.

Diagnostics and code

- [ ] Diagnostics go through the `log` facade at the right level, without repeating the component ID inside its scope.
- [ ] Standard-stream output is written from a dedicated thread.
- [ ] Library code has no panics; invariants carry `// INVARIANT:` and `unsafe` carries `// SAFETY:`.
- [ ] Locks go through `drasi_contracts::sync`.

Tests

- [ ] The declaration tests cover the lists, claims, refusals and change classes with `testing/declaration.rs`, and `assert_outputs_are_the_input_labels` where the kind has `outputs`.
- [ ] A plain reaction runs `ReactionConformance` (`lifecycle`, `cancelled_start`, `dispose_matrix`, `configuration_round_trip`, and `change_matrix`, `retry_after_failure`, `batching`, `erase`, `dispose_after_failed_initialize` and `apply` where they apply), on both Tokio flavours, and says in one comment why each other scenario does not apply.
- [ ] The scenarios also run against the built library through `LoadedTarget`.
- [ ] The rules no kit checks are tested in the crate: delivery IDs, the same split on retry, `skip` settlement, templates and routing, listener security and a dropped `handle` ([Tests the reaction writes itself](#tests-the-reaction-writes-itself)), as well as the destination protocol and the profile's duplicate behaviour.
- [ ] Tests write files only under the workspace's `target/`.

Documentation

- [ ] `README.md`, `DESIGN.md` and `CONFIGURATION.md` exist with the contents listed above.
- [ ] Public items and configuration fields have doc comments.
