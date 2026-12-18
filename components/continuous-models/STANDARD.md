# Continuous Model standard

This standard is the guide to writing a production continuous model: a
component of the continuous-model role that keeps its state up to date from
the changes on its inputs and writes the changes to that state on its
outputs. It applies to every crate in this directory and to any continuous
model published outside it. It states what a continuous model must do beyond
compiling against the plugin SDK (`drasi_plugin_abi::ABI_VERSION`), names the
SDK items it uses, and points to an existing plugin for each rule.

The [plugin SDK guide](../plugin-sdk/README.md) documents the SDK contracts
themselves, and
[Chapter 22 of the developer guide](../../lib/docs/developer-guide/README.md#22-write-a-continuous-model-plugin)
builds a continuous model step by step. The
[bootstrap provider standard](../bootstrap-providers/STANDARD.md) describes the
providers a continuous model's bootstrap input binds to, and the
[reaction standard](../reactions/STANDARD.md) the reactions that read its
output.

A continuous model's kind is written `<publisher>.continuous-model/<name>`
(`drasi.continuous-model/view`). A Continuous Query is a continuous model
whose factory sets `Capabilities::continuous_query`; it has no role, kind
family or construction path of its own. Everything in this standard applies to
it, and every capability it uses is open to any continuous model.

## The three implementations

Choose the implementation by where the model's state lives.

| Implementation | Use when | Component | Plugins |
|---|---|---|---|
| Volatile | The state is in memory and is rebuilt, or not needed, after a restart | your own type implementing `PluginComponent` + `PluginContinuousModel`, returned as `Component::ContinuousModel` | `middleware` (`drasi.continuous-model/middleware`), `policy`, `optimizer` (`drasi.continuous-model/optimizer`) |
| Stateful | The state and the output must survive a restart, or the model must replay, rebuild or recover | `continuous_model::StatefulContinuousModel<L>` over your `ContinuousModelLogic`, returned as `Component::ContinuousModel` | `query`, `view`, `geometry`, `middleware` (`drasi.continuous-model/stateful-middleware`) |
| Transactional | The model is a step inside its input's host transaction | your own type implementing `TransactionalComponent` (which extends `PluginContinuousModel`), returned as `Component::Transactional` | `arithmetic` |

A stateful model never implements the lifecycle, durable output, bootstrap,
recovery or output readers itself: the runtime does. A volatile or
transactional model implements the hooks this standard describes for its
profile.

## Packaging and layout

- The package is `drasi-continuous-model-<name>` in
  `components/continuous-models/<name>/`, with
  `crate-type = ["lib", "cdylib"]`, a `dynamic-plugin` feature (empty) and
  `[package.metadata.drasi-plugin]` with `abi-version` and `name`
  (`continuous-model-<name>`). A package with this name provides
  continuous-model kinds only (`drasi_contracts::check_package_role`); a
  package that provides several continuous-model kinds is still one package
  (`drasi-continuous-model-middleware` provides `middleware` and
  `stateful-middleware`). Check discovery with
  `cargo run -p xtask -- list-plugins`.
- Depend on `drasi-plugin-sdk` for every plugin contract: messages and codecs
  through `drasi_plugin_sdk::contracts`, graph values through
  `drasi_plugin_sdk::types`, logging through `drasi_plugin_sdk::log`. Never
  depend on `drasi-lib`, the Host SDK or a storage crate. Domain libraries the
  model needs are plain dependencies (`drasi-core` for the query evaluator,
  `regorus` for the policy, `good_lp` for the optimizer), and two models that
  share code share a `*-common` crate (`drasi-middleware-common` for the
  middleware and view pipeline).
- `lib.rs` holds the crate documentation, the kind constant (`<NAME>_KIND`,
  the kind's name in upper snake case: `POLICY_KIND`), the factory, a
  `pub fn plugin() -> anyhow::Result<PluginDefinition>` that builds the
  definition with `PluginDefinition::new` and
  `GraphChangeCodec::schema()`, and the export,
  `#[cfg(feature = "dynamic-plugin")] drasi_plugin_sdk::export_plugin!(plugin());`
  (gated so that static builds carry no duplicate FFI symbols).
  `config.rs` holds the configuration type, its parser and the function
  that publishes its schema, `definition()` (a free function, or an
  associated function of the configuration type: `PolicyConfig::definition`);
  `component.rs` holds the component or the logic.
  Further modules are named for what they hold (`policy/src/decide.rs`,
  `geometry/src/shape.rs`, `optimizer/src/worker.rs`).
- Names follow the derived name of the kind. For `drasi.continuous-model/<name>`
  with derived name Continuous `<Name>`: the factory is
  `Continuous<Name>Factory`, a component type of your own is
  `Continuous<Name>` (`ContinuousPolicy`), a `ContinuousModelLogic` is
  `<Name>Logic` (`ViewLogic`), and the configuration type is `<Name>Config`
  (`PolicyConfig`). A crate with two kinds prefixes the second
  (`StatefulContinuousMiddlewareFactory`).
- Every library crate root carries the workspace's no-panic lint attribute
  (`#![cfg_attr(not(test), warn(clippy::expect_used, …))]`, see the root
  `AGENTS.md`); use one module-file style (`foo.rs` beside `foo/`, no
  `mod.rs`, no `#[path]`); keep large test sets in `tests.rs` or
  `<module>/tests.rs`.

## The factory

The factory implements `drasi_plugin_sdk::Factory`. Every method is pure
except `create`, and even `create` performs no I/O.

| Method | Required | What a continuous model returns |
|---|---|---|
| `metadata()` | yes | `FactoryMetadata::continuous_model(KIND, &definition())` (ports `in` and `out`, both `GraphChangeCodec`), then `.with_capabilities(…)`, `.with_record_namespace(…)` and `.with_kind_capabilities(…)` |
| `configuration()` | yes | the same `config::Schema` the metadata publishes (`config::definition()`); `PluginDefinition::new` refuses a difference and an undescribed field |
| `declare(&DeclareRequest)` | yes | the instance's `InstanceDeclaration` ([Declaration](#declaration)) |
| `create(&CreateRequest, ControlSender, ServiceBindings)` | yes | `CreatedComponent` from `Component::ContinuousModel(Box::new(…))` or `Component::Transactional(Box::new(…))` |
| `supports_query_instrumentation()` | no (`false`) | `true` only for a model that implements evaluator and phase instrumentation. The Host accepts it from any continuous model and refuses it from another role ("query instrumentation requires a continuous model"); a model that is not a Continuous Query declares it the same way (`query/src/lib.rs`) |
| `owned_state_inventory()` | no (`None`) | present exactly when `Capabilities::owned_state_inventory` is declared; no continuous model here owns external state keyed by component ID |

`create` builds the component's descriptor with
`self.metadata().descriptor(request.id.clone())?`, which adds the bootstrap
ports the Host owns. It parses the configuration exactly as `declare`
does, takes each declared Host service from `ServiceBindings` (a stateful
model takes `services.processing`, which the SDK always binds when
`indexed_processing` is declared), and either carries an
`request.update_directive` into the new object or refuses it.

### Capabilities

`Capabilities` is the one declaration of what the component's object
implements. The SDK checks it when the plugin is defined, when it loads and
when the object is constructed. The fields a continuous model uses:

| Field | Declare it when | Implemented by |
|---|---|---|
| `output_progress` | `Some(Origin)` when the outputs own their progress boundary: a model that stamps its own producer identity, so that a subscriber keys on the model and resumes from the model's position; left `None`, the graph treats a continuous model's outputs as `Relay`, which passes its input's identity and progress through | `arithmetic` (`DESIGN.md` gives the reasoning), `middleware`, `policy`, `optimizer`; the stateful runtime |
| `output_snapshots`, `output_follows`, `output_replays`, `output_queries` | the object registers that reader for the port ([Output state and reads](#output-state-and-reads)) | `PluginComponent::output_readers` |
| `output_projections` | the output's current state is its input's state, transformed on read | `OutputReaders::with_projection` (`middleware`) |
| `record_namespaces` | always, through `FactoryMetadata::with_record_namespace` ([Ports, envelopes and namespaces](#ports-envelopes-and-namespaces)) | the records the model emits |
| `quiescent_bootstrap`, `bounded_bootstrap`, `durable_bootstrap`, `bootstrap_optional` | the model initializes from a bootstrap input ([Bootstrap](#bootstrap)) | `PluginContinuousModel::bootstrap_input` |
| `indexed_processing`, `volatile_processing`, `non_atomic_publication`, `committed_input_progress`, `durable_output`, `continuations`, `startup_continuation`, `wakeups`, `input_binding_updates`, `erases_owned_state` | set together by `continuous_model::capabilities(manages_updates)` for a stateful model | the stateful runtime |
| `continuations`, `startup_continuation` | the model may return part of its output and continue before admitting input | `PluginContinuousModel::continuations`, a `PluginContinuations` (`has_pending_emissions`, `continue_transform`; `policy`) |
| `wakeups` | the model asks to be woken for work outside its inputs | `PluginContinuousModel::wakeups`, a `PluginWakeups` (`wakeup_source`, `on_wakeup`; `optimizer`) |
| `input_binding_updates` | the model needs the graph's current incoming bindings | `PluginComponent::input_bindings` (`middleware`) |
| `binds_inputs` | the model needs the bindings at construction (`CreateRequest::inputs`); the graph then rebuilds it when they change | no plugin here declares it |
| `management`, `update_modes` | the live object takes some changes in place ([Management](#management)) | `PluginComponent::management` |
| `erases_owned_state` | the model's `Dispose` erases state it owns that outlives the object ([Lifecycle](#lifecycle)) | `dispose` |
| `transactional` | the model is a transaction step ([Transactional continuous models](#transactional-continuous-models)) | `TransactionalComponent` |
| `continuous_query` | the model is a Continuous Query: its descriptor carries the flag, and the Host gives it `QueryConfig` authoring and inspection (the `ContinuousQueryFactory` face), and warns about, or under `requirePluginQueryObservations` refuses, a missing query observation. Query telemetry and bootstrap labels need no flag ([Bootstrap](#bootstrap), [Errors and observability](#errors-and-observability)) | `query/src/lib.rs` |
| `query_observations`, `query_recovery_views` | the model publishes the canonical row and outbox observations, and the recovery views, of its one `output_queries` port. The SDK refuses `query_observations` without exactly one `output_queries` port on a continuous model, and `query_recovery_views` without `query_observations`; the Host binds the query observation backend for any continuous model | `query/src/lib.rs` |
| `port_formats`, `primary_ports` | a port offers a non-default schema, or the model has several ports of one direction | no plugin here declares them |

The handlers `bootstrap_input`, `durable_output`, `input_bindings`,
`management`, `continuations` and `wakeups` are present exactly when
declared, and the SDK refuses a handler that differs from its declaration
when it constructs the object, in either direction. The one hook with a
default outside a handler is the non-durable `delivery_completed`, which
succeeds: a model without durable output retains nothing the notification
could trim.

## Configuration

- Publish one `config::Schema` built from the same type the parser reads
  (`definition()` next to `<Name>Config` in `config.rs`). Keys are lowerCamelCase
  at every level (`#[serde(rename_all = "camelCase")]`), every struct is
  `#[serde(deny_unknown_fields)]`, and there are no snake_case aliases.
  Check the keys with `config::ensure_camel_case(&definition().published())`
  (`arithmetic/src/component.rs`, `policy/src/component/tests.rs`).
- Describe every field (`Field::new(name, type, required, description)`).
  A published default (`Field::default`) equals the serde default; a computed
  default uses `Field::default_description`. Closed value sets use
  `Field::allowed`, numeric bounds `Field::minimum`/`maximum`, nested shapes
  `Field::object` or `Field::constraint` with a `ConfigurationConstraint`.
- Declare in the schema every setting the graph can check before it builds
  the model, so a definition is refused when it binds rather than when the
  plugin constructs. The middleware kinds a model supports are a constraint on
  `middleware[].kind`: `drasi_middleware_common::Mode::constraint` for the
  middleware and view, `ConfigurationConstraint::middleware_declarations` over
  the factory's registry for the query. Construction validates against the
  same declaration (`drasi_middleware_common::Pipeline::new`).
- A setting DrasiLib fills from the graph is derived (`Field::derived`) and
  a definition may not write it: the output `stream`
  (`DerivedSetting::Stream`), the stateful runtime's `bootstrap`, `volatile`
  and `publication`, a bounded model's `bootstrap`
  (`policy/src/config.rs`, `optimizer/src/config.rs`) and the query's
  `inputs` (`DerivedSetting::Inputs`).
- Mark each secret field with `Field::secret()` and keep it out of `Debug`
  (`drasi_plugin_sdk::contracts::SecretString`). No continuous model here has
  a secret setting.
- `PluginComponent::configuration()` returns exactly the configuration the
  object runs with, including after an in-place update. A model that
  normalizes its configuration returns the normalized form
  (`optimizer/src/component.rs`, `ContinuousOptimizer::configuration`).

### Change marks and fingerprints

Mark each field with what a change means (`Field::change`):

- unmarked (`state`): the retained state or the output no longer applies; the
  graph recreates the model and rebuilds (`Rebootstrap`) or resets (`Reset`)
  its state;
- `ChangeClass::Runtime`: the field is bound when the component is built; the
  graph builds it again and keeps its state;
- `ChangeClass::Live`: the live object takes the change in place. Mark a
  field `live` only on a model that declares management and whose `apply`
  takes it, and only when the object can take every value of it or its
  `assess` refuses the change it cannot take (geometry's `limits` must fit
  the retained state, `geometry/src/component.rs`, `plan`).

The SDK computes the instance's fingerprints from these marks, so most
factories return no fingerprints from `declare`. Derived settings and secrets
never enter them. A model whose derived setting decides its results computes
its own fingerprints with that setting included
(`query/src/lib.rs`, `fingerprints`, adds the declared `inputs`). Raise
`FactoryMetadata::with_fingerprint_version` when the meaning of retained
state changes without a configuration change.

### The stateful runtime's shared options

A stateful model's schema includes the six options of
`continuous_model::configuration_fields()`: `bootstrap`, `volatile` and
`publication` (derived), `recovery` and `resetConfiguration` (`runtime`), and
`outboxCapacity`, whose published default and change mark the model gives as
a `continuous_model::OutputRetention` (`default`, `live`; the `Default` is one
output, `runtime`). Chain them after the model's own fields
(`view/src/config.rs`, `definition`). A model that raises output retention in
place passes `live: true` (`geometry/src/config.rs`, `definition`), and one
with a different retention default passes it (the query keeps 1000 outputs,
`query/src/config.rs`).
Parse the model's own settings after removing the shared names
(`continuous_model::OPTION_FIELDS`; `view/src/config.rs`, `ViewConfig::parse`): the runtime parses those
(`continuous_model::Options::checked`).

## Declaration

`Factory::declare` answers, from the configuration (secrets as
placeholders, `DeclareRequest::unresolved`), the descriptor and the claims of
the bound resources (`DeclareRequest::bound`), what the instance provides and
requires, its relational facts and, optionally, its fingerprints. It builds
nothing and performs no I/O. DrasiLib asks it before it commits a change and
the Host again at every build, after checking the schema.

1. **Apply the rules the schema cannot express**, by running the parsing and
   checks `create` runs, minus construction (each factory's private
   `check`). Compile what construction compiles: the query text
   (`drasi_query_common::check_query_text`), the policy's Rego
   (`policy::CompiledPolicy::compile`), the middleware pipeline
   (`Pipeline::new`).
2. **Refuse at the setting.** A rule about one setting refuses with a
   `ConfigurationRefusal` (`ConfigurationRefusal::at`/`ensure`, or
   `RefusesSetting::at_setting`/`within` on a `Result`); an entry of a list
   refuses at its index (`middleware[1]`, `pipeline[0]`). A rule about a secret
   setting must name it, because DrasiLib ignores only a refusal named at a
   placeholder.
3. **Return the claims of the profile.** Every claim lies within the kind's
   four lists, which `metadata` publishes with `with_kind_capabilities`; the
   SDK refuses a list that names a site the kind does not have when the
   plugin loads, and a claim outside the lists when the declaration is made
   (`checked_declaration`).

| Profile | Declaration | Kind lists |
|---|---|---|
| Volatile | `request.volatile_continuous_model()`: a volatile output identity on every output, new for every construction (`arithmetic`) | `wire::kind_lists::volatile_continuous_model()` |
| Volatile, serves a snapshot | also `.providing(Claim::output(Capability::StartingState, PortId::output()))` (`policy`, `optimizer`) | also `.with_provides(…)` of that claim |
| Volatile, loads its inputs' state | also relations `ComponentDescription::undeclared().with_upstream_initial_state(bootstrap)` from its derived `bootstrap` setting (`policy`, `optimizer`) | unchanged |
| Volatile, projects its input | when it projects, `startingState` on `out` and the relay `with_relayed_starting_state(PortId::output(), PortId::input())`, so DrasiLib gives it only when the input's producer does (`middleware`, `ContinuousMiddlewareFactory::declare`) | also `.with_may_provide(…)` of `startingState` |
| Stateful | `continuous_model::declare(request)` (`view`, `geometry`, `stateful-middleware`, `query`) | `continuous_model::kind_capabilities()` |

`continuous_model::declare` gives `startingState` on `out` and, from the
derived `bootstrap` setting, whether the model loads its inputs' state.
Once `processing` is bound it adds, under `volatile`, a volatile output
identity; otherwise `persistence`, a durable output identity with `replay`
(and `atomicCommit` under atomic publication), and requires `persistence` of
`processing`, `restartableOutput` of each input's producer and
`stableComponentIds`. The Host adds `indexedState` of `processing`, the
storage service it uses there. A plugin never declares a storage service.

Inputs are unkeyed unless declared. A model that deduplicates its input by
producer identity requires `exactlyOnceDelivery` or
`outputIdentity(volatile)` on that input
(`InstanceDeclaration::requiring_on_inputs`); the graph then refuses an edge
from a producer that cannot provide it. Never key processing on producer
identity without declaring it. No continuous model here keys its inputs.

## Ports, envelopes and namespaces

- Use the conventional ports `in` and `out` (`PortId::input()`,
  `PortId::output()`; `continuous_model::INPUT_PORT`/`OUTPUT_PORT`) unless the
  model needs more. Declare every data port in `FactoryMetadata::ports`
  (`with_ports`) with its schema and `PipeRequirements`, and with several ports
  of one direction name the primary one (`Capabilities::primary_ports`). A
  non-default format is a `Capabilities::port_formats` entry selected through
  the optional `ports` setting.
- Never declare a bootstrap port. `FactoryMetadata::descriptor()` adds the
  `bootstrap` input of a declared bootstrap profile and the `bootstrap`
  output of a port in `output_snapshots`, and the Host owns both.
- Declare each output's record namespace with
  `FactoryMetadata::with_record_namespace`, after `with_capabilities`:
  `RecordNamespace::ComponentId` when the model creates records in its own
  namespace (`geometry`, `optimizer`), `OutputDataset` when they carry the
  output dataset (`query`), `FromInput` when they keep the namespace they
  arrived with (`arithmetic`, `middleware`, `view`, `policy`). The namespace
  is never a setting: a definition names a model's records by what the
  factory declares.
- Decode and encode graph changes with `GraphChangeCodec`. Derive an output
  from its input with `GraphChangeCodec::derive_changes`, which keeps the
  input's annotations, source-transaction context included
  (`arithmetic/src/component.rs`); a stateful logic projects with
  `continuous_model::derive_output`, which returns `None` for an empty batch.
- A model that stamps its outputs declares `output_progress: Origin` and
  builds its producer identity with `GraphProducerIdentity::volatile(instance,
  graph, component, stream, ctx.output_incarnation(&PortId::output())?)` at
  its first start, the instance and graph taken from the request's
  `CreateRequest::scope`, so the same component in two graphs has two
  identities. It keeps the identity and its sequence across later starts of
  the same object, and annotates each output with
  `GraphProducerProgress::annotate(&mut envelope, &identity, sequence)`
  (`arithmetic/src/component.rs`, `middleware/src/component.rs`). It never
  chooses an incarnation. Sequences increase by one per output and fail on overflow
  (`checked_add`).
- `transform` refuses an envelope on an unknown port and a control envelope
  it does not implement (`SourceChange::Future` without scheduling) with an
  error, never a silent drop (`arithmetic`, `ContinuousArithmetic::transform`).
- A source transaction (a `drasi.source-transaction.v1` context entry) stays
  in one emission: keep the input's context on the output and never split one
  transaction across outputs unless the model declares how it completes them
  (`continuous_model::Settings::source_transactions`, the query's
  `sourceTransactions` setting, which requires atomic publication on a
  persistent store).

## Lifecycle

The graph drives a continuous model: it calls `transform` with one input at a
time, and `continue_transform` or `on_wakeup` only when declared, and forwards
the returned outputs through the output pipes. A model has no worker of its
own unless it declares one. The exporter refuses an invalid sequence of
hooks before plugin code runs, and every hook observes `ctx.cancellation()`
and `ctx.deadline()` across each await.

| Hook | The graph | The model must | It must never |
|---|---|---|---|
| definition (`plugin()`) | builds the `PluginDefinition` when the library is linked or loaded, and refuses invalid metadata, kind lists or schemas, an undescribed field, a factory-level capability without its implementation, and a kind of another role | return the same factories, metadata and schema every time | depend on configuration, environment or I/O |
| validate | checks a configuration against the published schema (types, required fields, constraints, unknown keys) before it calls `declare` or `create` | publish every rule the schema can express | rely on `create` for a rule the schema could state |
| `declare` | asks before it stores a change and at every build | apply its rules and return its claims ([Declaration](#declaration)) | build anything or perform I/O |
| `create` | constructs the object with its bound services | parse the configuration as `declare` does, compile everything configuration-derived (pipelines, policies, queries), build the descriptor, carry or refuse an update directive | open connections or start work |
| `initialize` | calls it once, before the first start | set up instance-lifetime resources; a model with none uses `passive_lifecycle!(initialize)` | start processing; after a failure only `Dispose(InitializationFailure, Preserve)` follows |
| `start` | assigns the outputs' incarnations (`StartContext::output_incarnation`) and sequence floors (`output_sequence_floors`), then starts | begin an activation: build the producer identity at the first start (`middleware`), clear state that does not outlive an activation (a bounded model with a configured bootstrap starts empty, `policy`), and refuse to start after a latched processing failure unless it rebuilds all its state here | choose an incarnation; leave work running after a failed or cancelled start |
| `pause` | calls no `transform`, `continue_transform` or `on_wakeup` until Resume | gate any work of its own: a model whose only work the graph drives is passive (`passive_lifecycle!(pause, resume)`, `arithmetic`); one with its own wakeups or workers gates them (`optimizer` closes its wakeup gate; a running solve publishes after Resume) or returns `lifecycle::unsupported(…)` | return success while its own work keeps emitting |
| `resume` | calls it after a completed Pause | reopen exactly what Pause closed | start a new activation |
| `stop` | stops delivering input | settle in-flight work and keep committed state; `Drain` finishes within the deadline, `Abort` cancels promptly; past the deadline return `LifecycleError::retryable` and keep owning the work (`optimizer`) | report an earlier transform failure as a Stop failure |
| `dispose` | requests `Erase` on every deletion and on the replacement of a reset, whether or not `erases_owned_state` is declared | under `Erase`, remove exactly the state the model owns, idempotently; a model that owns nothing completes it as a no-op (`passive_lifecycle!(dispose)`) | erase borrowed or shared state |
| `assess`, `apply` | plans a change from the fingerprints, asks the live object's `assess` whether it can lower that plan, then calls `apply` after a completed Pause (in place) or Stop (restart) | assess without side effects, and apply only the approved change ([Management](#management)) | apply a change whose request or plan no longer matches |
| reset | rebuilds or resets the state after a `state` change, after a reset its recovery policy allows (`recovery: autoReset`), or on an operator's request | for a stateful model, nothing: the runtime erases its processing state and initializes again; a volatile model is built afresh | keep state across a reset |

Declare `erases_owned_state` only for a model whose `Dispose` removes state
it owns that outlives the object: the stateful runtime erases its processing
and output-retention records through `HostProcessing`
(`StatefulContinuousModel::dispose`). A volatile model that only drops memory
declares nothing (`policy`, `optimizer`).

### Processing and failure atomicity

- A `transform` that fails part way must not leave half-applied state visible.
  Either stage the whole envelope and roll back on failure (the stateful
  runtime runs each batch in one host processing operation), or latch the
  failure so that every later operation fails until the model is reconstructed
  (`middleware/src/component.rs`, `ProcessingGuard`). A model holds no state
  outside its future that a dropped (cancelled) `transform` could leave
  inconsistent.
- With `continuations`, return a `PluginContinuations` from
  `continuations`; the graph calls its `continue_transform` while
  `has_pending_emissions` is true, before admitting new input;
  `startup_continuation` adds one call after each start, so output held while
  stopped is emitted at once (`policy/src/component.rs`). Return an empty batch
  when nothing remains.
- With `wakeups`, return a `PluginWakeups` from `wakeups`: its
  `wakeup_source` returns the `WakeupSource` and `on_wakeup` does the work
  (`optimizer/src/component.rs`). A stateful model schedules
  through `ContinuousModelLogic::next_due`/`due` instead.
- `PluginContinuousModel::delivery_completed` is the graph's
  all-branches-accepted callback for a model without durable output. A model
  that latches failures checks there that it is running and has not failed
  (`middleware`); others leave the default.

## Stateful continuous models

`continuous_model::StatefulContinuousModel` is the component of every
stateful continuous model, the Continuous Query included. Over the Host's
indexed processing it owns:

- the lifecycle and the atomic, non-atomic and volatile storage profiles;
- configuration identity, the producer epoch and committed input progress;
- bootstrap from a bound bootstrap provider or from the connected inputs'
  current state, including a first input connected after the model started;
- restart replay of unconfirmed output, rebuild after a gap in an input's
  retained history, crash-safe installation, and refusal when retained state
  cannot be trusted (`recovery: strict`) or a reset when allowed
  (`recovery: autoReset`);
- the output state: current rows, retained history, and the snapshot,
  snapshot-follow and replay readers;
- delivery confirmation, continuations, scheduled work and management.

The factory:

1. declares `continuous_model::capabilities(manages_updates)` with only its
   own additions (`..continuous_model::capabilities(true)` with
   `update_modes: vec![ComponentUpdateMode::InPlace]`, `geometry/src/lib.rs`);
2. publishes `continuous_model::kind_capabilities()` and declares with
   `continuous_model::declare`;
3. includes `continuous_model::configuration_fields(retention)` in its schema
   ([shared options](#the-stateful-runtimes-shared-options));
4. in `create`, calls `continuous_model::validate_reconstruction(request)`,
   which accepts a recreation that keeps the state (`Preserve`) and refuses a
   reconstruction directive whose data treatment disagrees with the
   configured startup, and builds
   `StatefulContinuousModel::new(request, descriptor, processing, logic, settings)`.

`continuous_model::Settings` carries what the runtime needs from the logic:
the output `stream`, the retained output `capacity`
(`continuous_model::output_capacity(request)`, default 1), the snapshot
`dataset` name, `identity` (the logic configuration retained state was built
from; retained state is reused only with an equal value) and
`source_transactions`.

### `ContinuousModelLogic`

The logic is the only code a stateful model supplies: how a batch of input
changes updates its private state, and which output changes it produces.
The runtime calls every hook inside a host processing operation, so the
logic's state commits atomically with the output and the input progress.

| Hook | Required | Supplies |
|---|---|---|
| `type State`, `type Prepared`, `type Evaluation` | yes | the private state (`()` when the output is the only state, `view`), a decoded batch, and an evaluation before projection |
| `open` | yes | opens the private state inside a bound operation, after any owned reset; rebuild in-memory structures here (`geometry`, `State::open`) |
| `prepare` | yes | decodes one batch (`GraphChangeCodec::decode_changes`) |
| `evaluate` | yes | applies a prepared batch to the state |
| `project` | yes | the output changes as an envelope numbered `sequence`, or `None` (`continuous_model::derive_output`) |
| `bind` | no | binds private stores to one operation; with `HostState`, `self.state.bind(context)` (`view`) |
| `reset` | no | clears in-memory state an owned storage reset does not reach (`geometry`) |
| `scope`, `bind_inputs` | no | the input scope a batch evaluates in, and the graph's current bindings (`query`) |
| `next_due`, `due`, `take_schedule_change` | no | scheduled work (`query`) |
| `committed`, `decorate`, `verify`, `verify_owner` | no | annotations on outputs and checks of stored outputs (`query`) |
| `row_mutations`, `restore_row`, `difference`, `rebuild_supported` | no | storage keys and the rebuild difference; the defaults key graph-element rows by identity and merge patches |
| `readers` | no | readers beyond snapshot, follow and replay, added once at construction (`query` adds its `QueryView` with `OutputReaders::with_query`) |
| `updates` | no | the in-place updates handler, a `ContinuousModelUpdates` (`plan_update`, `apply_update`; [Management](#management)), present exactly when the factory passes `true` to `capabilities` |

### Host state

`continuous_model::HostState` gives any logic the durable state the query
uses, in the same operation as its output. Keep one in the logic and bind it
in `bind`.

- `apply_inputs` applies a batch of changes to the retained complete images
  of the inputs (a patch needs a retained image), and `apply_inputs_where`
  retains only the inputs a filter accepts.
- `get_value`/`set_value` keep JSON values in named private tables, and
  `get_values` reads a whole table, for example to rebuild in-memory
  structures in `open` (`view/src/state.rs`, `geometry/src/state.rs`).
- With the SDK's `test-support` feature, `MemoryState` (and its
  `MemoryTransaction`) provides the same `ModelState` in memory for unit tests
  (`view/src/state.rs`).

### Update rules

`continuous_model::update_plan(request, in_place)` applies the rules every
stateful model shares: the shared options other than `outboxCapacity` never
change, retention only grows in place, and a reconstruction initializes from
its input again when `bootstrap` is configured (`Rebootstrap`) and starts
empty when not (`Reset`). The logic decides only whether its own settings can
change in place (`geometry/src/component.rs`, `plan`; `query/src/update.rs`).
`apply_update` builds the new configuration completely before it swaps it in,
so a failure leaves the model unchanged, and returns the retention the new
configuration requires (`geometry`, `GeometryLogic::apply_update`).

## Output state and reads

A continuous model's output is read in these ways, each through a reader the
model registers for the output port in `PluginComponent::output_readers` and
lists in its capabilities:

| Read | Registration | Capability | Used by |
|---|---|---|---|
| Snapshot: the current rows | `OutputReaders::with_snapshot` (a `SnapshotProvider`) | `output_snapshots` | the starting state of a downstream subscriber (its bootstrap) and a reaction's `output_snapshot_reads` |
| Snapshot and follow: the current rows, then a bounded live tail | `with_snapshot_follow` | `output_follows` | Host readers that hold a follow lease |
| Replay: retained outputs after a cursor | `with_replay` | `output_replays` | a subscriber that resumes, and durable delivery |
| Query view: the rows, head and history with the query description | `with_query` (a `QueryViewProvider`) | `output_queries` | DrasiLib's query read API |
| Projection: the input's rows mapped on read | `with_projection(out, in, projector)` (a `StateProjector`) | `output_projections` plus `output_snapshots` | the starting state of a subscriber, without keeping the rows |

- Registration is fixed at construction. The lists match the registrations
  exactly; the SDK refuses a mismatch, a duplicate or a non-output port.
  Retained updates reuse the same provider `Arc`s.
- Obtaining a reader performs no I/O and takes no processing slot. Each
  provider reads its own state, independent of a pending `transform`, and
  returns a typed result (`NotReady`, `Gap`, `EpochChanged`, `Retired`, …)
  rather than an empty answer.
- A snapshot is hidden until the model's initialization completes, and reads
  are served only while the component is started and not paused. Stop,
  restart and replacement close every follow lease.
- The stateful runtime registers snapshot, follow and replay over its
  `ContinuousModelOutput`; a logic adds more through `readers`. A volatile
  model that serves a snapshot keeps its published rows in a provider of its
  own (`policy/src/output.rs`, `optimizer/src/output.rs`), and retires it under
  an erasing Dispose.
- Results leave the graph only through reactions. A reaction receives a
  continuous model's changes on its input, its current rows as the starting
  state of a `snapshot_inputs` port, or a committed snapshot on demand through
  `output_snapshot_reads` (see the reaction standard's starting state). Each
  uses the snapshot reader above, so a model that a reaction must read whole
  registers one.

## Bootstrap

A continuous model can initialize from a bootstrap input. The graph connects
the `bootstrap` input to a bound bootstrap provider or to its inputs'
bootstrap outputs (their current state), and blocks data operations and
output reads until the model completes. Declare at most one profile.

- **Quiescent:** declare `quiescent_bootstrap = Some(port)` and return
  `BootstrapInput::Quiescent` from `PluginContinuousModel::bootstrap_input`,
  a `PluginBootstrapInput` handler. Records arrive through `bootstrap`;
  `bootstrap_completed` publishes the initialized state. The provider must be
  quiescent; the graph refuses any other when the edge binds. No continuous
  model here uses this profile.
- **Bounded:** for a volatile model that keeps its inputs' current state in
  memory (`policy`, `optimizer`). Declare `bounded_bootstrap = Some(port)`
  and `bootstrap_optional`, publish the derived `bootstrap` setting and
  declare `with_upstream_initial_state` from it. Return
  `BootstrapInput::Bounded`, a
  `PluginBootstrapInput<BoundedBootstrapCuts>` handler. With `bootstrap`
  configured, every activation starts empty: discard what the object retained, load the records in
  `bootstrap`, and in `bootstrap_completed` compute the output, install the
  cuts, and only then make the output readable. The first activation of an
  object publishes its output as the output's starting state; a later one
  emits the difference from what it published before it stopped, so a
  subscriber that stayed connected converges. Call
  `cuts.covers(&input.envelope)?` before transforming a live envelope and
  emit nothing for a covered one. The completion is quiescent or a set of
  output cuts; a source position is refused.
- **Durable:** declare `durable_bootstrap = Some(port)` (it requires
  indexed processing and `committed_input_progress` on that port), return
  `BootstrapInput::Durable`, a `PluginDurableBootstrapInput` handler, stage
  watermarks and completion atomically in `bootstrap_completed`, and implement
  `reset_bootstrap` and, for a rebuild, `begin_rebuild`. The stateful runtime
  implements this profile; no plugin implements it by hand.
- **Status:** `bootstrap_status` returns a `BootstrapStatus`: `configured`
  (the configuration asks for a starting state, the derived `bootstrap`
  setting), `complete`, and `reset_allowed`. The Host checks it against the
  bound edges before activation, and calls `reset_bootstrap` only while
  initializing, and only when `reset_allowed` is true or the processing state
  is on a store that does not survive a restart.
- **Labels:** a model that reads only some labels declares them in
  `declare`, and the Host sends them in every bootstrap request the model
  makes, so each provider serves only the matching elements:
  `declaration.relations =
  declaration.relations.with_bootstrap_labels(Some(BootstrapLabels::new(nodes,
  relations)?))` (`ComponentDescription::with_bootstrap_labels`;
  `host-sdk/src/plugins/tests/bootstrap_labels.rs`, `LabelledModelFactory`).
  Any continuous model may declare them; none (the default) asks for each
  producer's complete state. A Continuous Query declares the labels its
  query text and inputs name, and none when its middleware or input
  pipelines can rename or derive labels or it matches an unlabelled node or
  relation.

## Durable output

The stateful runtime implements durable output; a model that implements it by
hand declares `durable_output` (which requires indexed processing, committed
input progress and `startup_continuation`), lists the replayable ports in
`output_replays`, and commits its business state, the retained output and
its sequence together through `HostProcessing::run_output`.

- `PluginContinuousModel::durable_output` returns the `PluginDurableOutput`
  handler.
- `PluginDurableOutput::delivery_completed(outputs)` is the graph's
  all-branches-accepted callback for the batch a `transform` or continuation
  returned. Advance the durable delivery position there, checking that the
  confirmed sequence is the pending one; a repeated confirmation of a
  delivered sequence succeeds. It does not mean the reactions downstream
  finished their work.
- `PluginDurableOutput::resume_delivery` is called each time the Host has
  bound the output destinations (after Start, and whenever processing begins
  again). Mark retained, unconfirmed output for replay; never recompute it.
- Refuse new input while output awaits confirmation, and replay it through
  `continue_transform`. A redelivery carries the same producer identity and
  sequence; one committed completion is not exactly-once external delivery.

## Transactional continuous models

A transaction step runs inside its input's host transaction. The Host's
`TransactionModel` owns isolation, recovery, the outbox and the commit.

- Declare `capabilities.transactional`, keep exactly one input and one
  output, and return `Component::Transactional` from `create`. The SDK refuses
  a transactional factory with control, readiness, wakeups or continuations.
- Implement `TransactionalComponent`: `transaction_input_schema`,
  `transaction_output_schema` (`GraphChangeCodec::schema()`) and
  `transform_in_transaction(input, &HostTransactionContext)`.
- Keep all mutable business state in the `HostTransactionContext`
  (`get`/`put`/`remove` for values, `get_element`/`put_element`/
  `remove_element` for element images) and derive the output with
  `context.derive(&input, changes)`. The step has no commit, no workers, no
  wakeups, no continuations and no external effects; `self` holds only
  configuration (`arithmetic/src/component.rs`,
  `ContinuousArithmetic::transform_in_transaction`).
- The same type also implements `PluginContinuousModel::transform` for
  standalone use, which is volatile. The two paths never run on one object:
  `transform_in_transaction` refuses while the object is started
  independently.

## Management

- The fingerprints plan every change; the live object can only lower that
  plan. A model whose objects take some changes live declares
  `management: true` with the live boundaries in `update_modes` (`InPlace`,
  `Restart`; `Recreate` is always possible and is not listed) and returns
  `PluginComponent::management`, a `PluginManagement`.
- Classify each field by the weakest safe boundary: per-envelope values can
  change in place (Pause); values bound at start need a restart (Stop);
  anything that changes output identity, streams, ports or retained state
  stays `state`, and DrasiLib plans its data treatment. `assess` returns
  `Assessment::supported(boundary, data)` within the change's class, or a
  stronger boundary when live facts forbid it (`policy`, `ContinuousPolicy::assess`,
  refuses in place when the proposed `maxRetainedInputs` is below what it
  retains); a failure is an error, never an implicit replacement.
  `drasi_plugin_sdk::update_planning` has the shared checks
  (`ensure_same_component`, `inputs_changed`, `BoundaryPlanner`).
- `apply` refuses, leaving the object unchanged, unless the request's current
  configuration equals the object's, the plan still matches and the proposed
  configuration validates. An in-place apply requires a completed Pause; a
  restart apply a stopped component.
- A model without management marks no field `live` and is built again on
  every change; say so in its `CONFIGURATION.md`.

## Errors and observability

- Return errors with context (`anyhow::Context`) and keep their causes. A
  configuration error is a `ConfigurationRefusal` at its setting. A lifecycle
  failure is a
  `LifecycleError` (`retryable`, `terminal`, `cancelled`); a typed processing
  failure carries its kind with `ClassifiedError::new(FailureKind::…, error)`.
  The stateful runtime reports retained state it cannot reuse as a
  `resetRequired` failure.
- No panics in library code: no `unwrap`, `expect`, `panic!` or indexing that
  can fail on a path reachable from the plugin interface. An `expect` that
  guards a true invariant carries `#[allow(clippy::expect_used)]` and an
  `// INVARIANT:` comment, and a constant is built in `const { … }`
  (`query/src/config.rs`, `DEFAULT_OUTBOX_CAPACITY`). Every `unsafe` block starts
  with a `// SAFETY:` comment; no continuous model here has one. Poisoned
  locks go through `drasi_plugin_sdk::contracts::sync`
  (`read_checked`, `lock_checked`; `geometry/src/component.rs`).
- Log through the `log` facade (`drasi_plugin_sdk::log`); never install a
  logger or write to stderr. Records made in a hook carry the component
  through its telemetry scope, so the text does not repeat its ID. Levels:
  error when the model failed and needs action, warn when degraded, info for
  a lifecycle transition, debug for a fact already reported.
- The stateful runtime records processing observations (`Observations`,
  passed to `evaluate` and `due`). Any continuous model may also publish
  canonical row and outbox counts for its one `output_queries` port
  (`Capabilities::query_observations`) and evaluator instrumentation
  (`Factory::supports_query_instrumentation` returning `true`), and the Host
  accepts both without `continuous_query`; the query declares both
  (`query/src/lib.rs`). Only a Continuous Query is warned about, or refused
  under `requirePluginQueryObservations`, when its observations are missing.
  A model that re-attributes handled-branch timing to its own output may do
  so when that output's producer is the model; a relay keeps the attribution
  it inherited.

## Tests

Use `drasi-plugin-sdk` with the `test-support` feature as a dev-dependency.

**Conformance kit.** Every continuous model runs
`drasi_plugin_sdk::testing::ContinuousModelConformance` on both Tokio
flavours.

- `ContinuousModelConformance::new(&factory, id, inputs)` takes the linked
  factory, the model's component ID and the graph's bindings of its inputs
  (`Vec<InputBinding>`, often empty). `id()` returns the ID as a
  `ComponentId`. The kit has no `with_host`: it always uses
  `TestHost::default()`, which binds exactly the services the factory
  declares (component state and credentials, with the default credentials).
  It binds no output snapshot reads and no indexed processing.
- The kit constructs through the factory as a Host does, in the graph scope
  `testing::host::scope()`: instance `conformance-instance`
  (`host::INSTANCE`), graph `conformance-graph` (`host::GRAPH`), generation
  1. Each constructed object gets a fresh output incarnation
  (`contexts::incarnations()`) and the same one at every start of that
  object.
- At each construction the kit checks that `configuration()` passes the
  schema, that the model returns exactly the declared handlers
  (management, input bindings, control, bootstrap input, durable output,
  continuations, wakeups) and that it is `Component::Transactional`
  exactly when `transactional` is declared.
- Every scenario except `stateful_declaration` refuses a factory that
  declares `indexed_processing`, with "a stateful continuous model runs over
  the Host's indexed processing: drive its lifecycle through the Host SDK
  and check its factory with stateful_declaration".
- A `ModelProbe` builds the inputs (`input(sequence)`: one change numbered
  `sequence` on the input port, successive sequences describing successive
  changes the model accepts) and may check the outputs of each
  (`check_outputs(sequence, &outputs)`), after the kit has checked that each
  is on a declared output port.

| Scenario | Checks | For |
|---|---|---|
| `lifecycle(config, &probe)` | Stop before Start, Start, a repeated Start refused, transforms on declared output ports, Pause (or `unsupported`) and Resume, Drain, a restart that keeps the model's producer identity and continues its sequence, Abort, dispose | volatile and transactional models |
| `cancelled_start(config, &probe)` | a pre-cancelled Start reports `Cancelled` or, when it awaits nothing, succeeds; after Stop the model starts and transforms | volatile and transactional models |
| `unknown_port(config, &probe)` | `transform` refuses an envelope on an undeclared port (the kit then stops the model) | volatile and transactional models |
| `dispose_matrix(config)`, `erase(config)`, `dispose_after_failed_initialize(bad)` | every `DisposeReason` with each intent the Host requests; an erase twice; a failed Initialize that disposes | volatile and transactional models |
| `configuration_round_trip(&[...])`, `change_matrix(&base, &cases)` | `configuration()` round-trips with the published defaults and camelCase keys (each top-level setting compared with its published default, so a nested default the model exposes must be written out in the case); the change class of each case, `None` for a configuration the factory refuses | volatile and transactional models (`change_matrix` for every model) |
| `apply(current, proposed, &probe)` | an update applied at its assessed boundary, the exposed configuration, a transform afterwards; it fails with "model must export management" without management, "update must be supported" when `assess` gives no plan, and "Replace is not a retained-object update" for a replacement | a model with management |
| `transactional(config, &probe)` | the transaction schemas are the port schemas; a fresh object continuing the same transaction state gives what one object gives, so no state is on the object; `transform_in_transaction` refuses while started on its own. `testing::TestTransaction` keeps one transaction in memory: `new(&step)`, the step's `context()`, `value(key)`, `element(&reference)`, and `close()`, after which every request fails as closed | a transactional model |
| `stateful_declaration(&base, live_retention)` | `continuous_model::capabilities` and `kind_capabilities`, the six shared options with the three derived, the claims and change marks of `assert_stateful_continuous_model_claims`/`marks`, and construction refused without indexed processing. `live_retention` is `true` when `outboxCapacity` is `live` (a growth applies in place) and `false` when a change of it rebuilds | a stateful model |

A stateful model's lifecycle, recovery and output belong to the stateful
runtime over the Host's indexed processing, which the kit does not imitate:
its lifecycle runs through the Host SDK suites (below). The arithmetic model
is the reference (`arithmetic/src/component.rs` `conformance`); the policy
and optimizer also run `apply` (`policy/src/component/tests.rs`,
`optimizer/src/component/tests.rs`), and the query runs
`stateful_declaration` and `change_matrix` (`query/src/tests.rs`,
`the_query_declares_the_stateful_runtime`).

No kit checks the rules below; each crate's own tests cover the ones that
apply to it:

- **Readers.** obtaining a reader performs no I/O and takes no processing
  slot, and a read reports a typed result
  ([Output state and reads](#output-state-and-reads)).
- **Continuations and wakeups.** the behaviour, not only the handler's
  presence: a model with continuations returns its output in parts and
  admits no input until `has_pending_emissions` is false (`policy`,
  `drain` in `policy/src/component/tests.rs`); a model with wakeups emits
  from `on_wakeup` and its wakeup source reports pending work
  (`optimizer/src/component/tests.rs`, `settle`).
- **Source transactions.** a source transaction stays in one emission.

- **Declarations.** `testing::KindDeclarations::new(&factory)` checks the
  kind lists; `declare`, `claim_sets` and `refusal` check each variant's
  claims and each refusal's setting (`arithmetic/src/component.rs`,
  `the_model_declares_only_a_volatile_output_and_every_setting_is_state`).
- **Change marks.** `KindDeclarations::change` for every field of its own
  (`query/src/tests.rs`, `each_query_setting_moves_the_fingerprint_its_meaning_requires`).
- **Configuration.** `config::ensure_camel_case`, unknown keys refused, every
  published default equal to the serde default, and every closed value set the
  schema declares refused by the schema and by construction alike (an
  undeclared middleware kind, `middleware/src/component/tests.rs`,
  `the_factory_declares_its_kinds_so_binding_rejects_undeclared_ones`).
- **References.** duplicate or undeclared names in configuration
  (`middleware/src/component/tests.rs`,
  `construction_rejects_duplicate_and_undeclared_pipeline_names`).
- **Processing.** multi-change and fan-out envelopes, output sequencing and
  producer identity, source-transaction context, and refusal of an unknown
  port or an unsupported control envelope.
- **Recovery behind the model.** a subscriber that restarts resumes on the
  boundary the model declares, and receives each change once: a DrasiLib
  instance with the model between a durable source and a subscriber behind a
  durable `qos` pipe (`host-sdk/tests/arithmetic_recovery.rs`; a plugin crate never depends on DrasiLib, so a graph-level test lives in the Host SDK suites).
- **Failure atomicity.** a failed `transform` leaves no partial state, and the
  model either recovers or latches until reconstruction
  (`middleware/src/component/tests.rs`,
  `a_failed_step_latches_until_the_component_is_reconstructed`).
- **Lifecycle** beyond the kit: pause gating of the model's own work
  (wakeups, workers), with the lifecycle contexts of
  `drasi_plugin_sdk::testing` (`policy/src/component/tests.rs`).
- **Bootstrap** for the declared profile, including completion gating of
  output reads; for the bounded profile also a restart that loads a different
  state, a covered live input, and a graph in which the model starts after
  its inputs hold rows
  (`host-sdk/tests/definition_corpus/documents/coverage/standard-models.yaml`).
- **Durable output** when implemented by hand: replay after restart without
  recomputation, idempotent `delivery_completed`, and `resume_delivery`.
- **Management:** `assess` for each class of change and `apply` refusing a
  stale request (`geometry/src/tests.rs`, `query/src/update/tests.rs`).
- **The loaded library**, through the Host SDK: `make test-dynamic-plugins`
  builds and tests each plugin with its `dynamic-plugin` exports, and the
  Host SDK suites drive the built libraries (`host-sdk/tests/plugin_pipeline/`
  for arithmetic and middleware, `host-sdk/tests/plugin_view.rs`,
  `host-sdk/tests/query_plugin/`, and the definition corpus for the policy,
  optimizer and geometry).

## Documentation

Each crate has:

- `README.md`: what the model computes, its kinds, its profile (volatile,
  stateful or transactional), bootstrap, recovery and restart behaviour,
  semantics and known limitations, linking to `CONFIGURATION.md` and to this
  standard;
- `CONFIGURATION.md`: every field (type, default, range, change class), an
  example definition, the kind's capabilities (provides, may provide,
  requires, record namespace, management), and what a change of each field
  does;
- crate-level `//!` documentation naming the kind and the factory, and doc
  comments on public items.

## Checklist

Packaging and layout

- [ ] Package `drasi-continuous-model-<name>`, `crate-type = ["lib", "cdylib"]`, a `dynamic-plugin` feature and `[package.metadata.drasi-plugin]` with `abi-version` and `name`.
- [ ] Depends on `drasi-plugin-sdk` for every plugin contract, never on `drasi-lib`, the Host SDK or a storage crate.
- [ ] `lib.rs` has the kind constant, the factory, `plugin()` and `export_plugin!` behind `#[cfg(feature = "dynamic-plugin")]`; `config.rs` has the configuration type and `definition()`.
- [ ] Names: `Continuous<Name>Factory`, `Continuous<Name>` or `<Name>Logic`, `<Name>Config`.
- [ ] The crate root carries the no-panic lint attribute; no `mod.rs`, no `#[path]`.

Factory and capabilities

- [ ] `metadata()` starts from `FactoryMetadata::continuous_model` and publishes `with_capabilities`, `with_record_namespace` and `with_kind_capabilities`; no setting chooses the record namespace.
- [ ] `configuration()` returns the schema the metadata publishes.
- [ ] Every declared capability is implemented, and every implemented reader, handler and hook is declared; `continuations` and `wakeups` are tested.
- [ ] `output_progress` is `Origin` when the model stamps its own producer identity, and that identity is built from the request's scope.
- [ ] `erases_owned_state` is declared only when `Dispose` erases state the model owns that outlives the object.
- [ ] No bootstrap port is declared.

Configuration

- [ ] The schema is built from the type the parser reads; keys are lowerCamelCase; every struct denies unknown fields.
- [ ] Every field is described; every published default equals the serde default.
- [ ] Closed value sets and nested shapes, including supported middleware kinds, are in the schema, and construction validates against the same declaration.
- [ ] Settings the graph fills are `derived`; secrets are `Field::secret()` and never printed.
- [ ] Every field carries the change mark its meaning requires; a `live` field belongs to a model with management and is applied in place or refused by `assess`.
- [ ] A stateful model includes `continuous_model::configuration_fields(retention)` and parses its own settings without `OPTION_FIELDS`.
- [ ] `PluginComponent::configuration()` returns what the object runs with.

Declaration

- [ ] `declare` runs the parsing and checks `create` runs, compiles what construction compiles, and performs no I/O.
- [ ] Each refusal names its setting or list entry, and a rule about a secret names that setting.
- [ ] The claims are those of the model's profile and lie within the kind's lists.
- [ ] An input keyed on producer identity requires `exactlyOnceDelivery` or `outputIdentity(volatile)`.

Envelopes and lifecycle

- [ ] Outputs are derived with `GraphChangeCodec::derive_changes` or `continuous_model::derive_output`, keeping the input's context; source transactions are never split.
- [ ] The producer identity is built from `ctx.output_incarnation` at the first start and kept, with its sequence, across starts.
- [ ] `transform` refuses unknown ports and unsupported control envelopes.
- [ ] `initialize` and `create` start no work; `pause` gates the model's own work or returns `unsupported`; `stop` honours `Drain`, `Abort` and the deadline.
- [ ] `dispose` implements `Preserve` and `Erase`, idempotently, erasing only owned state.
- [ ] A failed `transform` leaves no partial state, or latches until reconstruction; a latched model refuses `start` and `delivery_completed`.

Stateful models

- [ ] Built on `StatefulContinuousModel` with `continuous_model::capabilities`, `kind_capabilities` and `declare`.
- [ ] `create` calls `continuous_model::validate_reconstruction` and takes `services.processing`.
- [ ] `Settings::identity` is the logic configuration retained state depends on.
- [ ] Private state is kept through `HostState` (or its own stores bound in `bind`), never outside the processing operation.
- [ ] `plan_update` applies `continuous_model::update_plan`, and `apply_update` builds before it swaps.

Output, bootstrap and delivery

- [ ] Each read port is registered in `output_readers` and listed in the matching capability; readers do no I/O and report typed results.
- [ ] The snapshot is hidden until initialization completes.
- [ ] The declared bootstrap profile is implemented as this standard describes, with `bootstrap_status` reporting the configuration.
- [ ] A model that reads only some labels declares them with `ComponentDescription::with_bootstrap_labels`; one that cannot bound them declares none.
- [ ] A bounded model with a configured bootstrap starts empty on every activation, installs its cuts before its output is readable, and skips covered envelopes.
- [ ] Durable output, when implemented by hand, confirms in `delivery_completed`, replays in `resume_delivery` and refuses input while output is unconfirmed.

Transactions and management

- [ ] A transactional model has one input and one output, keeps all state in `HostTransactionContext`, and has no workers, wakeups, continuations or effects.
- [ ] Management is declared with its `update_modes`, `assess` only lowers the plan, and `apply` refuses a stale request and leaves the object unchanged.

Errors and observability

- [ ] Errors keep their causes and carry their failure kind; no panics on a path reachable from the plugin interface.
- [ ] Logs go through `drasi_plugin_sdk::log` at the levels above.

Tests and documentation

- [ ] A volatile or transactional model runs `ContinuousModelConformance` (`lifecycle`, `cancelled_start`, `unknown_port`, `dispose_matrix`, `erase`, `configuration_round_trip`, `change_matrix`, and `apply`, `transactional` and `dispose_after_failed_initialize` where they apply) on both Tokio flavours; a stateful model runs `stateful_declaration` and `change_matrix`.
- [ ] Tests also cover declarations, references, processing, failure atomicity, pause gating of the model's own work, the bootstrap profile, management and the loaded library.
- [ ] `README.md`, `CONFIGURATION.md` and crate documentation exist and match the code.
