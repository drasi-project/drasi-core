# Capabilities and compatibility

DrasiLib decides whether a configuration can work from what kinds and
instances **declare**, never from configuration keys or a first delivery.
Each kind publishes four lists of capabilities; each instance declares the
capabilities it provides and requires at its sites; DrasiLib matches every
requirement against the producer, the connection, the bound resource or the
scope that must provide it, at configuration, at start, at each build and at
binding. A configuration that cannot work is refused at the field that asks
for it, before anything is stored.

The developer guide teaches this in
[Declare what a component guarantees](../../lib/docs/developer-guide/README.md#declare-what-a-component-guarantees).
The Rust types are in `drasi_contracts` (`Capability`, `Claim`, `Site`,
`KindCapabilities`, `InstanceDeclaration`, `Fingerprints`, `Incompatibility`).

## Contents

- [The capability set](#the-capability-set)
- [Sites](#sites)
- [Laws](#laws)
- [A kind's four lists](#a-kinds-four-lists)
- [What `declare` returns](#what-declare-returns)
- [Fingerprints and change marks](#fingerprints-and-change-marks)
- [When checks run](#when-checks-run)
- [Connection rules](#connection-rules)
- [Scope requirements](#scope-requirements)
- [State-store services and slot requirements](#state-store-services-and-slot-requirements)
- [Standard kinds](#standard-kinds)
- [Resource kinds](#resource-kinds)

## The capability set

The set is closed: it ships with DrasiLib, is versioned with the plugin ABI
and contains 23 entries (counting both output-identity grades), all general
properties. Each capability is asked in one
**dimension**: of a connected producer's output and the connection, of the
resource bound to a slot, or of the component's scope.

| Capability | Dimension | Meaning |
|---|---|---|
| `restartableOutput` | connection | After a restart, a subscriber that kept its position gets exactly what follows it |
| `outputIdentity(volatile)` | connection | The output carries a producer identity that is new for each construction |
| `outputIdentity(durable)` | connection | The output carries a producer identity that is stable across restarts |
| `replay` | connection | The output, or its connection, can publish again from a committed position |
| `startingState` | connection | The output can give a new subscriber its current contents |
| `atomicCommit` | connection | The output is published in the same commit as the producer's state and input progress |
| `exactlyOnceDelivery` | connection | Each change reaches the subscriber once: an output with a durable identity that can be replayed, read over a lossless pipe |
| `fifoPerStream` | connection (transport) | FIFO for each logical producer stream |
| `rankedEventOrder` | connection (transport) | Merged by event time and query-local rank |
| `backpressure` | connection (transport) | Capacity pressure waits or refuses instead of dropping |
| `explicitAcknowledgement` | connection (transport) | Delivered events are acknowledged separately |
| `transactions` | connection (transport) | Atomic delivery and acknowledgement in a negotiated scope |
| `retainedHistory` | connection (transport) | Retained history within the declared storage lifetime |
| `persistence` | binding | Committed data survives a process restart |
| `indexedState` | binding | A store maintains indexed graph elements and relations, versions, aggregation state, scheduled work, current results, retained output and progress |
| `keyValueState` | binding | A store keeps values by key, such as a component's own entries or saved positions |
| `stableComponentIds` | scope | A component keeps its ID across restarts |
| `configurationPersistence` | scope | The instance's configuration, its allocated IDs and change history survive a process restart |
| `reconstructible` | scope | The component can be built again from its stored configuration |
| `secrets` | scope | Secret references can be resolved |
| `identity` | scope | Credentials can be obtained |
| `temporaryStorage` | scope | A private location, removed at shutdown |
| `childInstanceIsolation` | scope | Components can run in a child instance |

`defaults.pipeRequirements` in a [graph definition](graph-definition.md#defaults)
names the transport terms, plus `durableAcceptance`, `replay` and
`exactlyOnce`, which are matched as `persistence`, `replay` and
`exactlyOnceDelivery`.

A provided capability satisfies a requirement of the same capability at an
equal or higher grade: `outputIdentity(durable)` satisfies a requirement of
`outputIdentity(volatile)`.

## Sites

A claim is placed at a site of the component that makes it, never at another
resource.

| Site | Written | Holds for |
|---|---|---|
| The component | `Claim::component` | The component itself |
| One output port | `Claim::output(capability, port)` | That port |
| One input port | `Claim::input(capability, port)` | That port |
| Every output | `Claim::any_output` | Each data output port |
| Every input | `Claim::any_input` | Each data input port |
| One slot | `Claim::slot(capability, slot)` | The resource bound to that dependency slot |

Where each capability can be claimed:

- A connection capability is provided on an output (`exactlyOnceDelivery`
  also on the component, for a reaction's destination) and required on an
  input (a transport term also on an output; `atomicCommit` and
  `exactlyOnceDelivery` also of the component itself).
- A binding capability (`persistence`, `indexedState`, `keyValueState`) is
  provided at the component and required of a slot or of the component's own
  state. A component provides `persistence` for its own data; a state store
  provides `indexedState`, `keyValueState` and, when it is durable,
  `persistence` at itself, and a dependency slot requires them of the
  resource bound to it.
- A scope capability is provided and required by the component.

A claim anywhere else is a defect of the kind, refused when its plugin loads
or declares.

## Laws

What a provided claim implies is added to it:

- `outputIdentity(durable)` also provides `outputIdentity(volatile)` and
  `restartableOutput` at its site.
- `configurationPersistence` also provides `stableComponentIds`.
- A provider of `configurationPersistence` (a persistent configuration store)
  requires `reconstructible` of every component.
- A component that provides `persistence` for its own data requires
  `stableComponentIds`, because its data is keyed by its ID.

A capability that is not claimed is not provided; a requirement that is not
claimed requires nothing.

## A kind's four lists

Every component factory publishes its kind's lists
(`ComponentFactory::kind_capabilities`; for a plugin
`FactoryMetadata::with_kind_capabilities`), and so does every provider factory:
`ProviderFactoryMetadata::new` declares its role's lists, and a factory that
replaces them (`with_kind_capabilities`) must keep the role's `provides`. A
bootstrap factory has no lists: its compatibility is the bootstrap output its
pure `describe` returns, matched at the bootstrap edge.

| List | Meaning |
|---|---|
| `provides` | What every instance provides |
| `mayProvide` | What an instance provides depending on its configuration and bound resources |
| `requires` | What every instance requires |
| `mayRequire` | What an instance requires depending on its configuration and bound resources |

For `outputIdentity`, a provided grade is the highest the kind can provide. An
instance's claims must lie within its kind's lists:

```text
kind.provides ⊆ instance.provides ⊆ kind.provides ∪ kind.mayProvide
kind.requires ⊆ instance.requires ⊆ kind.requires ∪ kind.mayRequire
```

The lists are checked when a plugin loads: every claim at a site the kind has,
claimable there, and the four lists disjoint per site. A declaration outside
them is a defect of the kind, refused as "kind … declares a claim outside its
lists". A kind whose instances claim nothing publishes empty lists.

The plugin SDK has lists for common shapes: `wire::kind_lists::volatile_source`,
`untracked_source`, `progress_source`, `volatile_continuous_model` and
`delivery_reaction`; `continuous_model::kind_capabilities` for a stateful
continuous model; and, from the contracts, `KindCapabilities::origin_outputs`
and the resource roles' lists `KindCapabilities::state_store`, `secret_store`
and `identity_provider`.

## What `declare` returns

Every component factory implements a pure `declare`
(`ComponentFactory::declare`; for a plugin `Factory::declare(&DeclareRequest)`,
ABI `FactoryVtable::declare`). It sees the component's configuration with
secrets as placeholders, its descriptor, the graph's inputs (for a factory
that binds them) and the claims of the resources bound to its slots. It builds
nothing and performs no I/O. It returns an `InstanceDeclaration`, or refuses
with a `ConfigurationRefusal` naming the setting. A state store factory
declares its configuration's durability instead
(`StateStoreFactory::durability`), and what the store provides at itself
follows from it: `declare`, which no factory overrides, returns
`state_store_claims` of that durability.

| Field | Meaning |
|---|---|
| `provides` | The claims the instance provides |
| `requires` | The claims the instance requires |
| `relations` | Its relational facts (`ComponentDescription`): per-port relay and atomic relations, outputs whose starting state is their input's (`relayedStartingState`), whether it starts only after its subscribers (`startsAfterSubscribers`), its permanent-failure policy (`onPermanentFailure`), whether its inputs initialize from their producers (`upstreamInitialState`), whether its inputs must share one consistent cut (`requiresSharedInputCut`), whether it has its own component-wide seed (`localSeed`), a source's bootstrap coordination offer and element identity, whether it re-reads its live stream for a returning subscriber (`rereads`), the node and relation labels it reads (`bootstrapLabels`; none means every element), which the Host asks a plugin continuous model's producers for in every bootstrap request. The Host adds the facts of the bootstrap ports it owns |
| `fingerprints` | `{version, state, runtime}` of its configuration; see below. Absent for a kind that computes none |

An output that relays its input's starting state gives `startingState` only
when every producer connected to that input does. A plugin kind declares each
such output a state projection (`Capabilities::output_projections`); a relay
outside them is a defect, "kind … declares a relay it does not project"
([plugin interface](plugin-interface.md#factories)).

DrasiLib declares the kinds it owns itself: an `application` source provides
a volatile output identity, or with `admission` a durable one with `replay`
and `persistence`; an `application` reaction with a snapshot input requires
`startingState` of its inputs; other application components claim nothing.

After construction, an instance's claims and relations must equal its
factory's declaration, or its creation fails terminally: "instance
description differs from its factory's declaration".

## Fingerprints and change marks

A fingerprint is the plugin's statement of which configuration changes are
meaningful. Each field of a plugin's configuration schema may carry
`x-drasi-change`:

| Mark | Meaning of a change to the field |
|---|---|
| `state` (also an unmarked field) | The component's stored state does not fit the new configuration |
| `runtime` | The component must be built again and keeps its state |
| `live` | The live object can take the change |

The plugin SDK computes the instance's fingerprints from the marks
(`config::fingerprints`): the **state** fingerprint over the `state` values
and the **runtime** fingerprint over the `state` and `runtime` values, so a
change to a `runtime` field changes only the runtime fingerprint; a `live`
field enters neither. Both carry the kind's fingerprint version
(`FactoryMetadata::with_fingerprint_version`). They are computed from resolved
values with secrets as placeholders, so a secret's value never enters them,
and never from derived settings. A kind without fingerprints gets DrasiLib's
fallback over its stored specification (`specification_fallback`,
`SPECIFICATION_FINGERPRINT_VERSION`), in which every change is a state change.
A predictable component ID is derived from the state fingerprint; for a kind
without fingerprints, from DrasiLib's fallback over the definition entry
without its wiring (`fallback_fingerprints`, `FALLBACK_FINGERPRINT_VERSION`).

How a change of a component is planned:

| What changed | Plan |
|---|---|
| The state fingerprint, or the fingerprint version | Recreate with Rebootstrap, when the factory can rebuild state (`ComponentFactory::supports_state_reconstruction`; for plugin kinds, see [Factories](plugin-interface.md#factories)) and the component gets a starting state; otherwise Reset: a new component whose own state is erased, keeping what the graph keeps for it |
| The runtime fingerprint | Recreate, keeping state; the live object may lower it to a restart |
| Neither | Recreate, keeping state; the live object may lower it to any boundary, in place included |

A live object that cannot be asked (busy, or not built) takes the cheapest
boundary its kind declares (`Capabilities::update_modes`), checked again when
the update is applied. A change of the stores a component binds is a state
change. A change of its input bindings is a state change for a factory that
rebuilds state from its inputs and a runtime change for one that binds them
when it is built. A rebuilt component's subscribers that keep state are
rebuilt with it. The guide shows this in
[Change a component's configuration](../../lib/docs/developer-guide/README.md#change-a-components-configuration).

A changed state store, secret store or identity provider entry is planned
from its provider's fingerprints too (`ProviderFactoryMetadata::fingerprints`
over the entry as stored, `graph::stored_configuration`), by
`graph::resource_update_plan`: the resource is built again and its running
users keep their state, except that a state change of a state store discards
the data they keep there and is refused unless the `retire` directive allows
it ([Managed configuration](managed-configuration.md#resource-dependencies)).

## When checks run

The same pure functions of `drasi-contracts` decide at every check point.

| Check point | When | What is matched | A refusal reports |
|---|---|---|---|
| Configuration | `apply_definition`, `preview_definition`, `make_values_permanent`, a merge, a partial edit (`create_managed_component`), seeding, `apply_desired_state`, snapshot restore | The whole proposed state, with the values resolved at the check: each input against its producer and connection, each slot against its bound resource, each scope requirement against the environment; the activation wait graph; each component the change adds or updates is asked to `declare` (an unchanged component is not asked again); each state store, secret store and identity provider entry is checked by its kind's own rules (`ProviderDescriptor::validate`) and asked what it provides (`ProviderDescriptor::declare`) | `DrasiError::InvalidConfig` carrying a `DefinitionError`: every problem, each at the field that asks for it. Nothing is stored |
| Start | Each start of the instance, when `DrasiLibBuilder::build` opens the stored configuration, after references resolve with this run's values and this process's facts (configuration store, temporary directory, child instances, application objects). `DrasiLib::start` resolves the references again; a change of their values is stored as a new revision and applied before the start continues, or it refuses the start, naming the fields and their references | The stored state again, including application objects and temporary stores | An instance-wide problem refuses the start. A component that does not match is not created ("component … will not be created: …"), and the rest start |
| Build | Every creation of a component | The component's scope requirements in this process; the Host also asks the plugin to `declare` again, checking the schema first | The component is not created and is reported failed |
| Binding | When the graph binds each connection and resource | Producer output claims × pipe × subscriber input claims (`check_edge`), a bootstrap edge's pairing (`check_bootstrap_edge`), a slot's requirements against the bound resource's claims (`check_dependency`) | The graph change is not rejected: the edge is `BindingState::Failed` and unbound, the subscriber carries a terminal Binding failure `GraphError::Incompatible` ("component … is incompatible: …"), unrelated components proceed, and reconciliation clears it once either side changes or the edge is removed |

A component whose configuration holds a reference that is unset at the check
is matched when it is built. A plugin's refusal through `declare` is reported
only for what the change adds or updates, at the setting it names; one at a
secret setting is ignored, because the secret is a placeholder. A store or
provider kind's refusal is reported at the setting it names
(`<section>.<name>.config.<setting>`, or `config` when it names none), tagged
[R7], and one at a secret setting is ignored; any other error from its rules
is a defect of the kind, reported at `kind` ("the kind's declaration is
defective: …"). The messages are
listed in [Errors and refusals](errors.md#compatibility-refusals).

## Connection rules

What a connection between a producer's output and a subscriber's input
provides (`connection_provides`):

- the transport terms its pipe provides;
- `persistence` and `replay` only when its pipe accepts durably, replays and
  is lossless (applies backpressure rather than dropping): a `qos` or
  `retained` pipe kept on a store that provides `persistence`, with
  `retention: backpressure`; otherwise neither;
- `exactlyOnceDelivery` when the pipe is lossless, the producer's output
  provides `outputIdentity(durable)`, and either the producer or the
  connection provides `replay`. A producer's replay sends again only output it
  has not confirmed, so it cannot restore an entry that a pipe without
  backpressure (`broadcast`, or `qos` with `retention: pruneOldest`) dropped
  after accepting it ([pipe QoS](pipe-qos.md#opt-in-operation-completion)).

What a subscriber's input requirement needs (`match_input`):

| Requirement | Met when |
|---|---|
| `restartableOutput` | The producer's output provides it, **or the connection provides `persistence`**. A component that keeps its state persistently requires it of every input, so a persistent subscriber reads a volatile producer only through a persistent lossless `qos` pipe; otherwise "give `…` `admission` or a persistent output, read it through a persistent lossless `qos` pipe, or keep `…` on a volatile store" |
| `outputIdentity` | The producer's output provides it at that grade or higher |
| `exactlyOnceDelivery` | The producer's output provides `outputIdentity(durable)` and the connection provides `exactlyOnceDelivery`. Otherwise the input is refused (M1.c); when its pipe can drop entries, a definition check places the refusal at the input's `pipe`: "… the connection's pipe can drop entries it accepted, which no replay restores: read `…` through a lossless pipe (`bounded`, or `qos` with `retention: backpressure`)" |
| `startingState` | The producer's output provides it (for an input with `initialState: true`) |
| `atomicCommit` | The producer's output provides it |
| `replay` | The producer's output provides it |
| a transport term | The connection provides it |

Further rules on connections:

- **Recovery paths.** A component's `recovery` beyond `acceptance` requires
  `persistence` and `replay` of each data connection into it and its
  participants, and the `publication` guarantee of each connection it is read
  through (M1.f): a `broadcast` pipe and a pipe with `retention: pruneOldest`
  or `gapPolicy: skipWithNotification` cannot carry one, nor, for a guarantee
  that survives `processRestart`, a pipe kept on a volatile store;
  `publication` also needs a `qos` or `retained` pipe.
- **`qos` replay.** A `qos` pipe with `recovery: {kind: replay}` keeps replay
  receipts by the producer's output identity. It requires `persistence` of
  the pipe's store and `outputIdentity(durable)` of the producer's output:
  "`recovery` receives `…`'s outputs again after a restart by their identity
  and requires `outputIdentity(durable)` of `…`; … remove `recovery`, or read
  a producer whose output identity is durable".
- **Durable output.** A component that keeps its output in persistent state
  until each subscriber acknowledges it (a durable time merge, middleware
  model or transaction) requires `persistence` of each connection that reads
  it: read it through a `qos` pipe on a store that provides `persistence`,
  with `retention: backpressure`.
- **Admission.** A source with `admission` is read only through its journal.
- **Shared `qos` channel.** Pipes that share one channel are written the
  same, and each `subscriber` has one owner.
- **Bootstrap pairing.** A bootstrap provider's completion, pairing protocol,
  served namespace and element identity must match the subscriber's bootstrap
  input and the source's coordination offer.
- **Catch-up.** A subscriber that commits its progress needs a producer that
  can re-read its live stream or catch it up from history through its
  bootstrap edge; otherwise the edge is refused at binding.
- **Activation.** The activation wait graph has no cycle.
- **Names.** Every name resolves in scope: a store, identity provider,
  secret store, component or bootstrap provider the definition declares, and
  each application component or store the program supplies.

## Scope requirements

The **environment** of a scope is what its resources and host provide. DrasiLib derives
it; nobody writes it.

| Capability | Provided by |
|---|---|
| `stableComponentIds` | a configuration store that provides `configurationPersistence`; predictable component IDs (`with_predictable_component_ids`); for one component, an `id` the definition writes |
| `configurationPersistence` | a persistent configuration store (`RedbConfigurationStore`) |
| `reconstructible` | every component the configuration can build again; never an object the program built (asked by a persistent configuration store) |
| `secrets` | a declared secret store (in an isolation group, one the group can see) |
| `identity` | a declared identity provider |
| `temporaryStorage` | a temporary directory (`with_temporary_directory`) |
| `childInstanceIsolation` | an isolation host (`with_isolation_host`) |

A component that keeps data on a store that provides `persistence`, or keeps
external state keyed by its ID, requires `stableComponentIds`: "configure a
persistent configuration store, turn on predictable component IDs, give `…`
an `id`, or keep `…` on a store without persistence".

## State-store services and slot requirements

Rule **M1.h** matches every capability required of a slot against the resource
bound to it, independently. It covers `indexedState` and `keyValueState` as
well as `persistence`; one missing service must not be reported as though all
the slot's requirements were absent. A refusal names the component, slot,
required service and store, for example:

```text
`late-orders` requires `indexedState` of its `processing` [M1.h]; store `positions` provides none: name a store that provides `indexedState`
```

Whoever reads and writes the store states the requirement. Plugin authors
declare Host services, not storage-service requirements by hand. The Host
adds the following requirements to a kind's lists and to a declaration while
its slot is bound:

| Host service | Slot | Required service |
|---|---|---|
| Indexed processing | `processing` | `indexedState` |
| Component state | `state` | `keyValueState` |
| Source progress | `source_progress` | `keyValueState` |
| Handled input progress | `input_progress` | `keyValueState` |
| Delivery reaction | `delivery` | `keyValueState` (and `persistence`) |
| Source admission | `admission` | No direct store requirement: the slot contains a journal, whose store is checked separately |

`delivery` is always bound: its requirements are in `requires`. The other
storage-service requirements are in `mayRequire`; a declaration adds them
only when the slot is bound, even for an in-memory store.

| DrasiLib-owned user | Slot or setting | Required service |
|---|---|---|
| Middleware and transaction models | `indexes` | `indexedState` when persistent |
| Source time merge | `storage` | `indexedState` when persistent |
| Declared `QueryConfig` query | `indexes` | `indexedState` |
| Durable QoS or retained journal | `inputs[n].pipe.stateStore` | `indexedState` |
| Source admission journal | `admission.stateStore` | `indexedState` |
| Shared-storage QoS group | Its bound state store | `indexedState` |
| Application component | `storage` | No automatic requirement: the program owns its use |
| Delivery tracking for any component | `delivery` | `keyValueState` |

Shared storage (`SharedStorageGroup`) is programmatic, not a graph-definition
section. A graph definition's query binds `processing` and takes the Host's
`processing` row instead of the declared query's `indexes` row.

Every state store in this repository provides **both** services,
independently of durability (`KindCapabilities::state_store()`,
`state_services`, `drasi_contracts::state_store_claims`). A temporary store
loses only `persistence`, not either service. No state store provides only
`keyValueState`; what such a store needs is open work
([CW-178](../../lib/docs/computation-graph-remaining-work.md#cw-178)).

A resource built by hand must carry its store's claims, or binding fails.
`drasi_lib::graph::state_store_claims` takes a store object; the contracts
helper of the same name takes its `StorageDurability`.

```rust,ignore
let resource = ResourceHandle::new(
    ResourcePurpose::State,
    Arc::new(PluginProcessingResource::new(store.clone())),
)
.with_claims(drasi_lib::graph::state_store_claims(store.as_ref()));
```

`QueryStateStoreResource::handle` already supplies the store's claims.

## Standard kinds

The lists below are each kind's lists with the laws applied
(`KindCapabilities::with_laws`), the form every check uses. A plugin kind's
lists are what its factory publishes (`FactoryMetadata`,
`ProviderFactoryMetadata`) when `PluginLibrary::from_definition` loads the
plugin's `plugin()`, with the Host's storage-service additions described
above; a built-in kind's are its `ComponentFactory::kind_capabilities`. The
bridge kinds are DrasiLib's built-in bridge, not plugins, but publish their
lists the plugin way: a host registers `drasi_bridge::built_in()` through
`PluginLibrary::from_definition` ([plugin catalogue](plugins.md#built-in-bridge)).
Sites: "outputs" and "inputs" mean every data output or input; "slot" names a
dependency slot; a claim without a site is at the component.

**Sources**

| Kind | Provides | May provide | Requires | May require |
|---|---|---|---|---|
| `drasi.source/postgres-transactions` | `restartableOutput` (outputs), `persistence` | — | `persistence` (slot `source_progress`), `stableComponentIds` | `keyValueState` (slot `source_progress`) |
| `drasi.source/postgres-changes` | — | `restartableOutput` (outputs), `persistence` | — | `persistence` (slot `source_progress`), `keyValueState` (slot `source_progress`), `stableComponentIds` |
| `drasi.source/mysql-transactions` | `restartableOutput` (outputs), `persistence` | — | `persistence` (slot `source_progress`), `stableComponentIds` | `keyValueState` (slot `source_progress`) |
| `drasi.source/mysql-changes`, `drasi.source/mysql-positional-changes`, `drasi.source/mysql-untracked-transactions` | — | — | — | — |
| `drasi.source/mssql-changes` | — | `restartableOutput` (outputs), `persistence` | — | `stableComponentIds`, `keyValueState` (slot `source_progress`) |
| `drasi.source/sqlite-replay-transactions` | `restartableOutput` (outputs), `persistence` | — | `persistence` (slot `source_progress`), `stableComponentIds` | `keyValueState` (slot `source_progress`) |
| `drasi.source/sqlite-changes`, `drasi.source/sqlite-transactions` | — | — | — | — |
| `drasi.source/github` | `restartableOutput` (outputs), `persistence` | — | `persistence` (slot `source_progress`), `stableComponentIds` | `identity` (when an identity provider is bound and `token` is not set), `keyValueState` (slot `source_progress`) |
| `drasi.source/http`, `drasi.source/grpc` | `outputIdentity(volatile)` (outputs) | `restartableOutput`, `outputIdentity(durable)`, `replay` (outputs); `persistence` | — | `stableComponentIds` |
| `drasi.source/otel` | `outputIdentity(volatile)` (outputs) | `restartableOutput`, `outputIdentity(durable)`, `replay` (outputs); `persistence` | — | `stableComponentIds`, `keyValueState` (slot `state`) |
| `drasi.source/kubernetes` | `outputIdentity(volatile)`, `startingState` (outputs) | — | — | `identity` |
| `drasi.source/bridge` (built in, `drasi-bridge`) | `outputIdentity(volatile)` (outputs) | `restartableOutput`, `outputIdentity(durable)`, `replay`, `startingState` (outputs); `persistence` | — | `persistence` (slot `admission`), `stableComponentIds` |
| `drasi.source/counter`, `drasi.source/mock` | — | — | — | — |

A network source with `admission` on a store that provides `persistence`
provides a durable output identity, `replay` and `persistence`; without
`admission`, a volatile identity.

**Bootstrap providers.** Every bootstrap provider kind publishes empty lists:
`drasi.bootstrap-provider/postgres-snapshot`, `drasi.bootstrap-provider/postgres-coordinated`,
`drasi.bootstrap-provider/postgres-coordinated-changes`, `drasi.bootstrap-provider/mysql-snapshot`,
`drasi.bootstrap-provider/mysql-coordinated`, `drasi.bootstrap-provider/mssql-snapshot`,
`drasi.bootstrap-provider/mssql-coordinated`, `drasi.bootstrap-provider/sqlite-snapshot`,
`drasi.bootstrap-provider/sqlite-coordinated`, `drasi.bootstrap-provider/github-coordinated`, `drasi.bootstrap-provider/http`,
`drasi.bootstrap-provider/mock`, `drasi.bootstrap-provider/kubernetes-snapshot`. Their compatibility is their bootstrap
description (completion, pairing protocol, element namespace and identity),
matched at the bootstrap edge.

**Continuous models**

| Kind | Provides | May provide | Requires | May require |
|---|---|---|---|---|
| `drasi.continuous-model/query` | `startingState` (`out`) | `restartableOutput`, `outputIdentity(volatile)`, `outputIdentity(durable)`, `replay`, `atomicCommit` (outputs); `persistence` | — | `restartableOutput` (inputs), `persistence` (slot `processing`), `indexedState` (slots `processing` and `indexes`), `stableComponentIds` |
| `drasi.continuous-model/view`, `drasi.continuous-model/geometry`, `drasi.continuous-model/scheduler`, `drasi.continuous-model/stateful-middleware` | `startingState` (`out`) | `restartableOutput`, `outputIdentity(volatile)`, `outputIdentity(durable)`, `replay`, `atomicCommit` (outputs); `persistence` | — | `restartableOutput` (inputs), `persistence` (slot `processing`), `indexedState` (slot `processing`), `stableComponentIds` |
| `drasi.continuous-model/middleware` | `outputIdentity(volatile)` (outputs) | `startingState` (`out`) | — | `keyValueState` (slot `input_progress`) |
| `drasi.continuous-model/optimizer`, `drasi.continuous-model/policy` | `outputIdentity(volatile)` (outputs), `startingState` (`out`) | — | — | `keyValueState` (slot `input_progress`) |
| `drasi.continuous-model/arithmetic` | `outputIdentity(volatile)` (outputs) | — | — | `keyValueState` (slot `input_progress`) |

A stateful continuous model (the first two rows) always gives starting state.
On a volatile store its output carries a volatile identity. On a store that
provides `persistence` it provides `persistence`, a durable output identity
with `replay` (and `atomicCommit` with `publication: atomic`), and requires
`persistence` of its `processing` resource, `restartableOutput` of each input
and `stableComponentIds`. The query's `indexes` slot is the store of a
declared `QueryConfig` query, which binds its store directly instead of
through `processing`.

Arithmetic's outputs carry the model's own producer identity, new at every
construction and scoped to the instance and graph, and their own progress
boundary (`outputProgress: Origin`, `Capabilities::output_progress`).
DrasiLib treats a continuous model that declares no `outputProgress` as
relaying its inputs' progress boundary (`Relay`).

**Reactions**

| Kind | Provides | May provide | Requires | May require |
|---|---|---|---|---|
| `drasi.reaction/http-delivery`, `drasi.reaction/grpc-delivery` | — | — | `exactlyOnceDelivery` (inputs), `persistence` (slot `delivery`), `keyValueState` (slot `delivery`) | — |
| `drasi.reaction/postgres-storedproc`, `drasi.reaction/mysql-storedproc`, `drasi.reaction/mssql-storedproc` | — | `exactlyOnceDelivery` | `stableComponentIds`, `persistence` (slot `delivery`), `keyValueState` (slot `delivery`) | `outputIdentity(volatile)` (inputs), `exactlyOnceDelivery` (inputs), `identity` |
| `drasi.reaction/bridge` (built in, `drasi-bridge`) | — | `persistence` | — | `exactlyOnceDelivery` (inputs), `stableComponentIds`, `keyValueState` (slot `input_progress`) |
| `drasi.reaction/http`, `drasi.reaction/grpc`, `drasi.reaction/log`, `drasi.reaction/capture`, `drasi.reaction/profiler` | — | — | — | `keyValueState` (slot `input_progress`) |
| `drasi.reaction/sse` | — | — | — | — |
| `drasi.reaction/dashboard` | — | — | — | — |

The dashboard declares a snapshot input on `in`; the Host initializes each
bound alias through its producer's ordinary output snapshot. It provides
no durable delivery or persistence claim.

A stored-procedure reaction requires `exactlyOnceDelivery` of its inputs, or
with `deliveryGuarantee: atLeastOnce` an output identity.

**Built-in kinds** (registered by DrasiLib; see
[Middleware model](middleware-model.md), [Transaction model](transaction-model.md),
[Source time merge](time-merge.md), [Application components](application-components.md))

| Kind | Provides | May provide | Requires | May require |
|---|---|---|---|---|
| `drasi.continuous-model/transaction` | `persistence`; `restartableOutput`, `outputIdentity(volatile)`, `outputIdentity(durable)`, `replay`, `atomicCommit` (outputs) | — | `persistence` (slot `indexes`), `indexedState` (slot `indexes`), `restartableOutput` (inputs), `stableComponentIds` | — |
| `drasi.continuous-model/transactional-middleware` | `outputIdentity(volatile)` (outputs) | `restartableOutput`, `outputIdentity(durable)`, `replay`, `atomicCommit` (outputs); `persistence` | — | `persistence` (slot `indexes`), `indexedState` (slot `indexes`), `restartableOutput` (inputs), `stableComponentIds` |
| `drasi.continuous-model/source-time-merge` | `outputIdentity(volatile)` (outputs) | `restartableOutput`, `outputIdentity(durable)`, `replay`, `atomicCommit` (outputs); `persistence` | — | `persistence` (slot `storage`), `indexedState` (slot `storage`), `restartableOutput` (inputs), `stableComponentIds` |
| `drasi.source/configuration-changes` | `outputIdentity(volatile)` (outputs), `startingState` (`out`) | `restartableOutput`, `outputIdentity(durable)`, `replay` (outputs); `persistence` | — | `stableComponentIds` |
| `drasi.source/topology` | — | — | — | — |
| `drasi.source/query-scheduled` (internal) | `restartableOutput` (outputs) | — | — | — |
| `drasi.source/application` | `outputIdentity(volatile)` (outputs) | `restartableOutput`, `outputIdentity(durable)`, `replay` (outputs); `persistence` | — | `stableComponentIds` |
| `drasi.reaction/application` | — | — | — | `startingState` (inputs) |
| `drasi.continuous-model/application`, `drasi.bootstrap-provider/application`, `drasi.service/application` | — | — | — | — |

The laws add `outputIdentity(volatile)` and `restartableOutput` wherever
`outputIdentity(durable)` is provided, and `stableComponentIds` to the
requirements wherever `persistence` is provided; the rows above include them.

<a id="providers"></a>

## Resource kinds

| Kind | Provides | May provide | May require |
|---|---|---|---|
| `drasi.state-store/rocksdb` | `indexedState`, `keyValueState` | `persistence` (every non-temporary store) | `temporaryStorage`, `stableComponentIds` |
| `drasi.state-store/garnet` | `indexedState`, `keyValueState` | `persistence` (when its configuration declares that the server keeps data across a restart, `durability: processRestart`) | `stableComponentIds` |
| `drasi.state-store/memory` | `indexedState`, `keyValueState` | — | — |
| `drasi.state-store/application` | `indexedState`, `keyValueState` | `persistence` when the object's declared durability survives a process restart | — |
| `drasi.secret-store/file`, and every other secret store (`drasi.secret-store/application`) | `secrets` | — | — |
| `drasi.identity-provider/test`, `drasi.identity-provider/github-app`, and every other identity provider (`drasi.identity-provider/application`) | `identity` | — | — |
| the memory configuration store | nothing | — | — |
| `RedbConfigurationStore` | `configurationPersistence` (and so `stableComponentIds`); requires `reconstructible` of every component | — | — |

A temporary store keeps `indexedState` and `keyValueState` but provides no
`persistence`, whatever its kind: its data is removed at shutdown. It requires
`temporaryStorage` of its scope, a temporary directory. A store provides
`persistence` exactly when its declared `StorageDurability` guarantees
surviving a process restart (`drasi_contracts::state_store_claims`).
