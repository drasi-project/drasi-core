# Continuous Model standard

This guide states what a production continuous model (`PluginComponent` +
`PluginContinuousModel`, or a `TransactionalComponent`) must do beyond
compiling against the plugin SDK (`drasi_plugin_abi::ABI_VERSION`). It applies
to every crate in this directory. A continuous model that maintains state is
built on the SDK's
[stateful continuous model runtime](#stateful-continuous-models), which
implements durable output, durable bootstrap, recovery, continuations and
scheduling for it; the `query`, `stateful-middleware`, `view` and `geometry`
continuous models run on it. The stateless `middleware` continuous model is the
reference for projected current state, and `arithmetic` for a transaction
participant. The general rules in the [source standard](../sources/STANDARD.md)
for configuration, errors and documentation apply unchanged, and the
[bootstrap provider standard](../bootstrap/STANDARD.md) describes the bootstrap
providers a continuous model's bootstrap input binds to. This guide records
what is different for continuous models. For the SDK contracts themselves, see
the [plugin SDK guide](../plugin-sdk/README.md).

A continuous model's kind is written `<publisher>.continuous-model/<name>`,
for example `drasi.continuous-model/view`, and the SDK refuses a kind whose
role segment is not `continuous-model`. The names in this guide (`query`,
`view`, `middleware` and the others) are the names of those kinds.

A continuous model is driven by the Host: it has no independent worker unless it
declares one (wakeups, continuations). The graph calls `transform` with one
input envelope at a time and forwards the returned envelopes through the
output pipes.

## Stateful continuous models

A stateful continuous model reads changes on `in`, maintains state, and
publishes the changes to that state on `out`. A Continuous Query is one such
continuous model: the one whose factory sets `Capabilities::continuous_query`.
There is no query role.
`drasi_plugin_sdk::continuous_model::StatefulContinuousModel` is the component
for all of them. It owns:

- lifecycle and the atomic, non-atomic and volatile storage profiles;
- configuration identity, the producer epoch and committed input progress;
- bootstrap from a bound bootstrap provider or from the connected input's
  current state, including a first input connected after the continuous model
  started;
- restart replay of unconfirmed output, rebuild after a gap in the input's
  retained history, crash-safe installation, and refusal when retained state
  cannot be trusted;
- the materialized output: current rows, retained history, and the snapshot,
  snapshot-and-follow and replay readers;
- delivery confirmation and scheduled work.

An implementation supplies a `ContinuousModelLogic`: how a batch of input changes
updates its private state and which output changes it produces.

| Hook | Supplies |
|---|---|
| `State`, `bind`, `open`, `reset` | Private state kept through the Host in the component's state store, for example a query evaluator and its indexes; `()` when the output is the only state |
| `prepare`, `evaluate`, `project` | Decode a batch, apply it to the state, and project the output changes numbered by the runtime |
| `next_due`, `due`, `take_schedule_change` | Optional scheduled work |
| `decorate`, `verify`, `verify_owner` | Optional annotations on outputs and checks of stored outputs |
| `row_mutations`, `restore_row`, `difference` | Optional storage keys and rebuild difference; the defaults key graph-element rows by identity and merge patches |
| `readers`, `plan_update`, `apply_update` | Optional extra output readers and in-place updates |

Construct it from the factory with
`StatefulContinuousModel::new(request, descriptor, processing, logic, Settings { stream, capacity, dataset, identity, source_transactions })`.
`identity` is the logic configuration retained state was built from; retained
state is reused only with the same value. The factory declares
`continuous_model::capabilities(manages_updates)` (adding only its own extras,
such as `continuous_query`), publishes `continuous_model::kind_capabilities()`
as its kind lists, declares components with `continuous_model::declare`, and
publishes `continuous_model::configuration_fields()` for the shared options
`bootstrap`, `volatile`, `publication`, `recovery`, `resetConfiguration` and
`outboxCapacity`. The Continuous Query declares the same six options in its own
schema, with its own `outboxCapacity` default.

The [Continuous Query](query) supplies query evaluation, its result
projection and its query read API. The
[stateful middleware](middleware/README.md#stateful-middleware) supplies only
its pipeline. The [view](view) supplies its complete-image pipeline and keeps
each current input and the outputs it produced in its state store.
[Geometry](geometry) keeps its inputs, memberships and records there, and
rebuilds its in-memory members and pair index from them in `open`; it also
plans updates against its open state, through `plan_update`.

`continuous_model::HostState` gives any implementation the same durable state the
query uses: `apply_inputs` applies a batch of graph changes to the current full
inputs, kept in the element index (a patch needs a retained full image), and
`apply_inputs_where` retains only the inputs a filter accepts. `get_value` /
`set_value` keep JSON values in named private tables, and `get_values` reads a
whole table, for example to rebuild in-memory structures in `open`. `bind` it
in `ContinuousModelLogic::bind` so each runtime operation reads and writes the
operation's state. With the `test-support` feature, `MemoryState` provides the
same state in memory, with transactions, for unit tests.

`continuous_model::update_plan` applies the update rules every stateful continuous model
shares: the shared options other than `outboxCapacity` cannot change, output
retention may only grow in place, and a reconstruction initializes from its
input again when `bootstrap` is configured. An implementation decides only
whether its own settings can change in place. A factory that accepts
reconstruction directives checks them with `continuous_model::validate_reconstruction`.

## Ports

- Declare every data port in `FactoryMetadata::ports` with its schema and
  `PipeRequirements`. Use `GraphChangeCodec::schema()` for graph-change data;
  a non-default format goes in `Capabilities::port_formats` and is selected
  through the optional `ports` configuration field.
- Never declare a bootstrap port. `FactoryMetadata::descriptor()` derives the
  `bootstrap` input from `quiescent_bootstrap`/`bounded_bootstrap`/
  `durable_bootstrap`, and the Host owns it.
- When a continuous model has several inputs or outputs, name one primary of each
  direction in `Capabilities::primary_ports` if authoring shorthand should be
  able to name the component without a port.
- `transform` must refuse an envelope on an unknown port and a control
  envelope it does not implement (for example `FuturesDue` without
  scheduling), with an error rather than a silent drop.

## Declared capabilities and keyed inputs

`Factory::declare` is required and pure. It returns, from the configuration,
the descriptor and the claims of bound resources, the capabilities this
instance provides and requires at its ports and slots, and its relational
facts. Every claim lies within the kind's lists
(`FactoryMetadata::with_kind_capabilities`). The graph matches claims on every
edge when it binds; it never infers them later.

| Continuous model | Declaration | Kind lists |
|---|---|---|
| Volatile (new producer identity every construction) | `request.volatile_continuous_model()` (`arithmetic`); one whose output serves a snapshot (`Capabilities::output_snapshots`) also provides `startingState` there (`policy`, `optimization`). One that loads its inputs' current state (`Capabilities::bounded_bootstrap`) says so in its relations, from its derived `bootstrap` setting (`ComponentDescription::with_upstream_initial_state`; `policy`, `optimization`). One whose output projects its input's state (`Capabilities::output_projections`) provides `startingState` only when it projects, and declares the relay (`ComponentDescription::with_relayed_starting_state`), so DrasiLib gives it only when its input's producer does (`middleware`). | `wire::kind_lists::volatile_continuous_model()`, with `startingState` on `out` when it serves one (in `mayProvide` when it may not) |
| Stateful (`continuous_model::StatefulContinuousModel`) | `drasi_plugin_sdk::continuous_model::declare(request)` (`query`, `view`, `geometry`, `stateful-middleware`): `startingState` on `out`, and in its relations whether it loads its inputs' state (the derived `bootstrap` setting). Once `processing` is bound: with the derived `volatile` setting, a volatile identity; otherwise `persistence`, a durable identity with `replay` (and `atomicCommit` under atomic publication), requiring `persistence` of `processing`, `restartableOutput` of each input's producer and `stableComponentIds`. The Host adds `indexedState` of `processing`, the storage service it uses there; a plugin never declares a storage service. | `continuous_model::kind_capabilities()` |
| Output relays its input's progress | `InstanceDeclaration::new(ComponentDescription::undeclared().with_outputs(descriptor, OutputRelation::RELAY))` with `Capabilities::output_progress = Relay` (the continuous model default); a relay output claims no identity. | none |

Refuse a configuration at the setting a rule checks
(`ConfigurationRefusal::at`, `RefusesSetting::at_setting`), an entry of a list
at its index (`middleware[1]`, `pipeline[0]`). Check in `declare` everything
construction would refuse from the configuration alone, such as a query's text
or a policy's Rego, so a definition is refused before it is stored.

Inputs are unkeyed unless declared. A continuous model that deduplicates input
by producer identity (exactly-once over a durable producer, or at-least-once
with its own idempotency) requires `exactlyOnceDelivery` or
`outputIdentity(volatile)` at that input (`requiring_on_inputs`), and the graph
then refuses an edge from a producer whose output cannot provide it
(`Incompatibility::ProducerOutput`). Never key processing on producer identity
without declaring it: nothing detects an undeclared keyed input of a continuous
model, and the graph then admits a producer that cannot provide the identity. A
continuous model that commits its own input progress declares
`committed_input_progress` on that port.

Mark each configuration field that can change without rebuilding state with
`Field::change(ChangeClass::Runtime)` (the component is built again and keeps
its state; a live object that supports it lowers this to a restart) or
`ChangeClass::Live` (applied in place); unmarked fields are `state`. The SDK
computes the instance's fingerprints from these marks. Mark a field `live` only
when the live object can take the change in place. Where that depends on the
value or on retained state, its `assess` does not lower the boundary for a
change it cannot take: `outboxCapacity` only grows in place, and geometry's
`limits` must fit the retained state. The shared options of
`continuous_model::configuration_fields()` are marked already (`recovery`,
`resetConfiguration` and `outboxCapacity` are `runtime`; a continuous model
that raises retention in place marks `outboxCapacity` `live`). Derived settings
never enter a fingerprint; a continuous model whose derived setting carries
authored meaning computes its own fingerprints with it (the query adds its
declared `inputs`). Test lists, claims, marks and refusal locations with
`drasi_plugin_sdk::testing::KindDeclarations`,
`assert_stateful_continuous_model_claims` and
`assert_stateful_continuous_model_marks`.

Configuration that selects behaviour is declared in the configuration schema
the factory publishes, so the graph rejects an unsupported definition when it
binds the component. Use `Field::constraint` for nested shapes and closed value
sets. For example, the Continuous Middleware, Continuous View and Continuous
Query publish their supported middleware kinds as an enum on each `middleware`
entry's `kind` (`ConfigurationConstraint::middleware_declarations` for the
query, `drasi_middleware_common::Mode::constraint` for the others), rather
than discovering an unknown kind when the plugin constructs the component.
Construction still validates against the same declaration.

## Lifecycle hooks

| Hook | Required behaviour |
|---|---|
| `initialize` | Nothing to do for a Host-driven continuous model: everything configuration-derived (pipelines, expressions, schemas) is compiled at construction and checked in `declare`, so `initialize` is `passive_lifecycle!(initialize)` or a documented no-op. Start no workers and open no external connections. |
| `start` | Prepare a fresh processing epoch. A volatile continuous model builds its producer identity at its first start, from the incarnation the Host assigned the object (`ctx.output_incarnation(port)`); it never chooses one, and it keeps that identity and its sequence across later starts of the same object. The stateful runtime keeps its output sequence above `ctx.output_sequence_floors()`, the last sequence each output port carried, and reopens its committed state through `HostProcessing`. Observe `ctx.cancellation()`/`ctx.deadline()` across every await. A continuous model that latched a processing failure refuses to start until it is reconstructed, unless it rebuilds all of its volatile state here. |
| `pause` | A Host-driven continuous model may be passive (`passive_lifecycle!(pause, resume)`), also when it declares wakeups or continuations: the Host calls no `transform`, `continue_transform` or `on_wakeup` while paused. A continuous model that publishes its own wakeups or runs its own workers must gate them (`policy`, `optimization`) or return `lifecycle::unsupported(...)`. |
| `resume` | Reopen exactly what Pause closed. Output reads and their follow leases stay open across a pause and resume. |
| `stop` | Stop admitting work, settle in-flight state and keep committed state. `Drain` finishes the in-flight operation within the deadline; `Abort` cancels promptly. Never report an earlier transform failure as a Stop failure. |
| `dispose` | Implement both intents. Under `Erase`, remove exactly the state the continuous model owns (its processing and output-retention records) idempotently, and declare `erases_owned_state` (the stateful runtime, `policy` and `optimization` do). The Host requests `Erase` on every deletion, declared or not; a continuous model that owns nothing leaves the capability undeclared and completes Dispose as a no-op (`passive_lifecycle!(dispose)`: `middleware`, `arithmetic`). |

A `transform` that fails part-way must not leave half-applied state visible.
Either stage the whole envelope and roll back on failure (the
[stateful continuous model runtime](#stateful-continuous-models) rolls back the host
processing operation), or latch
the failure so that every later operation fails until the component is
reconstructed (`middleware`'s `ProcessingGuard`). A continuous model holds no state
outside its future that a dropped (cancelled) `transform` could leave
inconsistent.

## Durable output

The stateful continuous model runtime implements this section. A continuous model
whose outputs must survive a restart without recomputation
declares `durable_output`, `output_replays` for those ports, and uses the
Host's output-retention service through `HostProcessing::run_output`, which
commits business state, the retained output and its sequence together.

- **`delivery_completed(outputs)`** is the graph's all-branches-accepted
  callback for the batch `transform` (or a continuation) returned. Advance the
  durable delivery position there, validating that the confirmed sequence is
  the pending one; a repeated confirmation of an already delivered sequence is
  success. It does not mean downstream reactions finished their business work.
- **`resume_delivery`** is called each time the Host has bound the
  component's output destinations: after Start, and whenever processing begins
  again. Mark any retained, unconfirmed output for replay; do not recompute
  it.
- **`has_pending_emissions` / `continue_transform`**: with `continuations`,
  the graph keeps calling `continue_transform` while `has_pending_emissions`
  is true, before admitting new input. Declare `startup_continuation` to get
  one call after startup, so recovered output replays without waiting for an
  input. Return an empty batch when there is nothing to replay.
- Refuse new input while output awaits confirmation. A failed delivery can
  replay the same logical output identity; one committed completion is not
  exactly-once external delivery.

A volatile continuous model leaves these hooks at their defaults. One that
latches processing failures (`middleware`) also checks in `delivery_completed`
that it is running and has not failed.

## Bootstrap relay and status

A continuous model can initialize itself from a bootstrap provider bound to
its `bootstrap` input, and can serve its own current output as a snapshot to
downstream subscribers.

- **Quiescent initialization:** declare `quiescent_bootstrap = Some(port)` and
  return `BootstrapInput::Quiescent`, a `PluginBootstrapInput` handler, from
  `PluginContinuousModel::bootstrap_input`; the input port comes from the
  declaration. Records arrive through `bootstrap(InputEnvelope)`;
  `bootstrap_completed` publishes the initialized state. The bootstrap provider
  must be quiescent; the graph refuses any other when the edge binds. The Host
  blocks data operations and output reads until completion.
- **Bounded initialization:** the profile of a volatile continuous model
  that keeps its inputs' current state in memory (`policy`, `optimization`).
  Declare `bounded_bootstrap = Some(port)`, return `BootstrapInput::Bounded`,
  a `PluginBootstrapInput<BoundedBootstrapCuts>` handler, and declare
  `with_upstream_initial_state` from the derived `bootstrap` setting
  (`DerivedSetting::Bootstrap`), with `bootstrap_optional` so that
  `bootstrap: none` remains valid. Every activation starts from empty state
  and takes a fresh state: discard what the object retained, load the records
  in `bootstrap`, and in `bootstrap_completed` compute the output, install
  the cuts and only then make the output readable. The first activation of an
  object publishes its output as the output's starting state; a later one
  emits the difference from what the object published before it stopped, so
  that a subscriber that stayed connected converges. Call
  `cuts.covers(&input.envelope)?` before transforming a live envelope and
  emit nothing for a covered one. The completion must be quiescent or a set
  of output cuts; a source position is refused.
- **Durable initialization:** declare `durable_bootstrap = Some(port)` (it
  requires indexed processing and committed input progress on that port),
  return `BootstrapInput::Durable`, a `PluginDurableBootstrapInput` handler,
  from `bootstrap_input`, and stage watermarks and completion state atomically
  in `bootstrap_completed`.
- **Status:** `bootstrap_status` reports `configured` (the configuration asks
  for a starting state, from a bootstrap provider or from its inputs: the
  derived `bootstrap` setting), `complete` and `reset_allowed`. Declare
  `bootstrap_optional` when the configuration decides whether a bootstrap
  provider is used; the Host checks the status against the bound edges before
  activation. A durable handler also implements the required `reset_bootstrap`,
  which the Host calls only while initializing, and only when `reset_allowed`
  is true or the processing state is on a state store that does not survive a
  process restart.
- **Relay to subscribers:** list the output ports whose current state can be
  read as a snapshot in `output_snapshots` and register a snapshot reader for
  each in `PluginComponent::output_readers`, except a port in
  `output_projections`, which registers its projection reader instead (none
  when it does not project). A downstream query then initializes from the
  continuous model's output instead of bypassing it. The snapshot is hidden
  until initialization completes. A continuous model other than a Continuous
  Query sends no labels in its own bootstrap requests, so its snapshot is not
  bounded by a downstream query's labels; a Continuous Query sends the labels
  it reads.

## Transactions

- A continuous model that must join the Host's transaction declares
  `capabilities.transactional`, returns `Component::Transactional`, has exactly
  one input and one output, and implements `transform_in_transaction`. All
  mutable business state goes through the `HostTransactionContext`; the
  participant has no commit, no workers, no wakeups, no continuations and no
  external effects. The Host's `TransactionModel` owns isolation,
  recovery, the outbox and the commit.
- Source transactions (multi-change source commits) are delivered as ordinary
  envelopes carrying a `drasi.source-transaction.v1` context entry. A
  continuous model that changes the change set must keep the input's context on
  its emission (`GraphChangeCodec::derive_changes` preserves the input's
  annotations) and must not split one source transaction across emissions
  unless it declares how it completes them (the Continuous Query's
  `sourceTransactions` setting).

## Management

- The fingerprints plan every change: a state change recreates the
  continuous model with its state rebuilt or reset. A continuous model whose objects
  take some changes live implements `PluginManagement` and declares
  `management: true` with the live boundaries in `update_modes` (`InPlace`,
  `Restart`); its `assess` may only lower the boundary within the class.
- Classify each field by the weakest safe boundary: per-envelope values can
  change in place (Pause); values bound at start need a restart (Stop);
  anything that changes output identity, streams, ports or retained state needs
  replacement. Leave such fields marked `state`: DrasiLib then plans the
  data treatment (`Rebootstrap` or `Reset`). A change the object cannot make
  is an unsupported assessment (`Assessment::unsupported`).
- `apply` refuses, leaving the object unchanged, unless the request's current
  configuration equals the object's, the plan still matches and the proposed
  configuration validates. `configuration()` returns exactly what the object
  runs with, including after an update.
- A continuous model without management is replaced on every configuration
  change; say so in its README or `CONFIGURATION.md`.

## Tests

There is no continuous model conformance kit yet; each crate covers:

- `declare`/`metadata` agreement (every declared claim within the kind's
  lists), and that the published configuration schema
  rejects every unsupported value it declares closed (for example an
  undeclared middleware kind) while construction accepts the same set;
- duplicate or undeclared references in configuration;
- multi-change and fan-out envelopes, output sequencing and producer
  identity;
- failure atomicity: a failed `transform` leaves no partial state, and either
  the component recovers or it latches until reconstruction;
- the bootstrap profile it declares (quiescent, bounded or durable), including
  completion gating of output reads; for the bounded profile also a restart
  that loads a different state, covered live input, and a graph in which the
  component starts after its inputs hold rows
  (`host-sdk/tests/definition_corpus`,
  `documents/coverage/standard-models.yaml`);
- for durable output: replay after restart without recomputation,
  `delivery_completed` idempotency and `resume_delivery`;
- the loaded dynamic library through the Host SDK
  (`host-sdk/tests/plugin_pipeline/`, `plugin_view.rs`,
  `query_plugin/`).

## Documentation

Each continuous model crate has a `README.md` covering its kinds,
configuration, declared capabilities, bootstrap profile, recovery model and
known limitations, with crate-level `//!` documentation and doc comments on
public items.
