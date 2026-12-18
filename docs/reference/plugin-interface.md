# Plugin interface

A plugin is a crate that publishes one `PluginDefinition`: a set of factories
built with `drasi-plugin-sdk`. A host links it statically
(`PluginLibrary::from_definition`) or loads it as a shared library through the
**plugin ABI**, a set of versioned C tables in `drasi-plugin-abi`. Both paths
go through the same tables and register the same factories; state stores are
the exception, linked statically only. This page lists
the ABI's symbols, versions and limits, the payload format, the Host services
a factory can declare, the SDK traits each plugin role implements, and the
conformance kits that test a plugin.

The guide teaches writing plugins in
[Part V](../../lib/docs/developer-guide/README.md#part-v---extend-drasi-lib-with-plugins)
and loading them in
[Package and isolate extensions](../../lib/docs/developer-guide/README.md#19-package-and-isolate-extensions).
The detail is in:

| Document | Covers |
|---|---|
| [Plugin ABI](../../components/plugin-abi/README.md) | Every table, opcode, request and reply, ownership and cancellation rule |
| [Plugin architecture](../../components/plugin-architecture.md) | Crate responsibilities, loading sequence, FFI boundary, runtimes and lifecycle |
| [Plugin SDK](../../components/plugin-sdk/README.md) | The authoring API: factories, components, services, configuration schemas |
| [Host SDK](../../components/host-sdk/README.md) | Loading, registries, provider resources and management recipes |
| [Network components](../../components/network-common/NETWORK.md) | The HTTP, gRPC and SSE plugins' wire contract and limits |
| [Plugin catalogue](plugins.md) | Every plugin and kind in this repository |

## Versions

| Item | Value | Where |
|---|---|---|
| ABI version | `0.1.0` | `drasi_plugin_abi::ABI_VERSION` |
| ABI magic | `DRASICG0` (`0x4452_4153_4943_4730`) | `ABI_MAGIC`, first field of every table `Header` |
| Payload wire version | `1` | `WIRE_VERSION`; a plugin's metadata must declare it |
| Binary ABI marker | `drasi-plugin-abi=0.1.0` | Embedded by `export_plugin!`; read without loading the library (`read_abi_version_marker`) |

Every table starts with a `Header { magic, major, minor, size }`, validated
before any other field is read. While the major is 0, the Host accepts only its
own major and minor, and the table size must match that minor's layout. From
1.0 the Host accepts the same major with an older or equal minor, and tables grow
only by appending fields. `accepts_abi_version` applies the same rule to a
version string, for metadata and registry resolution. Anything else, and a
library without the plugin ABI, is refused before any callback runs; the
refusal texts are listed under [Loading](#loading).

## Package declaration

```toml
[package.metadata.drasi-plugin]
abi-version = "0.1.0"
name = "reaction-log"

[lib]
crate-type = ["lib", "cdylib"]

[features]
dynamic-plugin = []
```

```rust
#[cfg(feature = "dynamic-plugin")]
drasi_plugin_sdk::export_plugin!(plugin());
```

`cargo run --locked -p xtask -- list-plugins` lists the declared plugins, and
names the `publish = false` ones (the test plugins) it does not build or
publish. The declaration has exactly the keys `abi-version` and `name`; xtask
refuses any other key. Publication and registry resolution read `abi-version`
and the binary marker, never the package version, and a built library whose
marker differs from its `abi-version` is refused ("declared abi-version …
disagrees with binary ABI …"). Static builds leave `dynamic-plugin` off, so a
host linking several plugins has no duplicate symbols.

A plugin package, one with this declaration, never declares `drasi-lib` or
`drasi-host-sdk` in any dependency section (normal, build, dev or optional): a
test that needs a DrasiLib graph belongs in the Host SDK's test suites. Built
with `dynamic-plugin`, its normal and build dependencies include neither
`drasi-lib`, `drasi-core` nor the Cypher and GQL query and function crates;
only the query plugin (`drasi-continuous-model-query`) uses the query engine.
`make check-plugin-dependencies` (`ci/check_plugin_dependencies.py`) enforces
both rules, checks the SDK crates (`drasi-core-types`, `drasi-contracts`,
`drasi-plugin-sdk`) the same way, and refuses any crate under
`components/legacy` in the dependency graph. State stores, which are
static-only and build on `drasi-core`, have no such declaration.

`name` is the published plugin name, not a kind. For package
`drasi-reaction-log` it is `reaction-log`. Published `metadata.json` records
`package` (Cargo package) and `name` (published name); OCI uses
`io.drasi.plugin.name`, registry path `<registry>/plugin/<name>` and
directory tag `plugin.<name>`. Packages named `drasi-<role>-<name>` may
register only kinds of that role; a multi-role library uses a role-free
package such as `drasi-mock`. The check (`check_package_role`) reads the
plugin ID given to `PluginDefinition::new`, `new_with_bootstrap` or
`new_with_providers`, so pass the Cargo package name
(`env!("CARGO_PKG_NAME")`, as every plugin in this repository does); an ID
without the `drasi-` prefix is not checked. The SDK applies it to every
component, bootstrap and provider factory when it builds the definition, and
the Host again to the metadata of a library it loads: "plugin package `…` is
named for the … role and provides the … kind `…`: a package that provides
kinds of several roles carries no role in its name". Neither infers a kind
from the package.

## Exported symbols

`export_plugin!` exports every symbol. The Host refuses a library that lacks the
metadata or entry symbol or any extension table ("library does not export the
… table"); the logging installer is the one symbol the Host does without.

| Symbol | Table | Purpose |
|---|---|---|
| `drasi_plugin_metadata` | `Metadata` | The target triple and the plugin's metadata (JSON); on a failed definition, a failure status that the Host reports as "plugin definition failed: ..." |
| `drasi_plugin_entry` | `PluginHandle` | The factory tables |
| `drasi_plugin_logging` | `HostLogger` → `PluginLogger` | Installs the Host's log forwarder before any other plugin code runs; `set_max_level` changes the level later. A library without it has no Host logger |
| `drasi_plugin_configuration` | `ConfigurationMetadata` | The configuration descriptions of every factory's fields; the schemas are in the metadata |
| `drasi_plugin_info` | `PluginInfo` | Presentation (name, description, icon) and build provenance |
| `drasi_plugin_telemetry` | `PluginTelemetry` | Operation context, completed spans and logs, scoped metrics, handled timing, query observations |
| `drasi_plugin_batching` | `PluginBatching` | Batched reaction handling (`HANDLE_BATCH`) |
| `drasi_plugin_recovery` | `PluginRecovery` | Source progress and retention for factories declaring `source_progress` |
| `drasi_plugin_position_policy` | `PluginPositionPolicy` | The producer's rule for ordering its opaque input positions |
| `drasi_plugin_activation_credentials` | `PluginActivationCredentials` | Credentials resolved for each activation |
| `drasi_plugin_source_schema` | `PluginSourceSchema` | Reads of a source's data schema |
| `drasi_plugin_output_reads` | `PluginOutputReads` | Output snapshot, committed head, replay, query and projection reads |
| `drasi_plugin_output_follow` | `PluginOutputFollow` | A leased follow of an output: a coherent snapshot and a bounded live tail |
| `drasi_plugin_management` | `PluginManagement` | Live update assessment and apply |
| `drasi_plugin_bootstrap_coordination` | `PluginBootstrapCoordination` | A source's coordination of paired bootstrap providers |
| `drasi_plugin_bootstrap` | `PluginBootstrap` | Bootstrap factories and snapshot streaming |
| `drasi_plugin_providers` | `PluginProviders` | Secret store and identity provider factories |
| `drasi_plugin_delivery_reaction` | `PluginDeliveryReaction` | Delivery reactions whose deliveries the Host runs |
| `drasi_plugin_owned_state` | `PluginOwnedState` | Inventory and erasure of external state for orphan pruning |

The list of tables is the `extensions!` macro in `drasi-plugin-abi`; the SDK
generates its exports and the Host its symbol checks from it.

## Payloads and limits

| Payload | Format |
|---|---|
| Plugin metadata, configuration descriptions, plugin information, declarations, assessments | JSON |
| Bootstrap and provider factory metadata, envelopes and operation payloads | Named-field MessagePack with bulk binary buffers (wire version 1) |
| Lifecycle requests | MessagePack `LifecycleRequest` (request version 1) |

| Limit | Value |
|---|---|
| Metadata, manifest, description or assessment (`MAX_METADATA_BYTES`) | 1 MiB |
| One message crossing the ABI (`MAX_MESSAGE_BYTES`) | 64 MiB |

No Rust layout, allocator, future, trait object, `Arc`, `Bytes` or task-local
crosses the ABI. Borrowed bytes last for one call; owned buffers and handles
are released once, by their producer, from any thread. Asynchronous work is an
operation handle the Host polls; a poll never waits for I/O, and cancellation
is not rollback. Every entry point contains panics. The host and its plugins share the
System allocator, so no workspace crate installs a global allocator.
Libraries stay loaded for the life of the process; loaded code is trusted
in-process code, not a sandbox.

Every call returns a `Status`:

| Code | Name | Meaning |
|---|---|---|
| 0 | `OK` | Success |
| 1 | `INVALID_ARGUMENT` | A null, malformed, oversized or out-of-range argument |
| 2 | `UNSUPPORTED` | The operation or capability is not supported |
| 3 | `FAILED` | Failed; the error buffer says why |
| 4 | `PANICKED` | A panic was contained; the callee may be damaged |
| 5 | `CANCELLED` | Cancelled before completion |
| 6 | `CLOSED` | Stopped, revoked or released |
| 7 | `BUSY` | Another operation holds the slot, or a limit is reached |
| 8 | `PROTOCOL` | The caller broke the call protocol |

A failure keeps its typed parts across the ABI: its failure kind, a
reaction's delivery class and, for a refused configuration, the
`ConfigurationRefusal` with the setting it names (the SDK's `Failure::refusal`;
`Failure::refused` builds one).

The component operation codes (`START`, `NEXT`, `TRANSFORM`, `HANDLE`, ...,
`INITIALIZE` 24, `DISPOSE` 25, `RESUME` 26, `APPLY` 28) and their requests are
listed in the [plugin ABI guide](../../components/plugin-abi/README.md#lifecycle-and-update-management).

## Factories

A factory's `FactoryMetadata` declares its implementation identity (the
[factory kind](../identifiers.md#factory-kinds)), role, configuration version
and schema, ports, reaction completion, `Capabilities`, its kind's four
capability lists and its fingerprint version; `FactoryMetadata::source`,
`continuous_model`, `reaction` and `service` start one for each role with its
ports (a service has none). Every key of a factory's configuration schema, at
every level, is lowerCamelCase, checked when the plugin definition is built
("configuration key `…` is not lowerCamelCase"). The Host reads
`Factory::metadata` and `Factory::configuration` once, through the metadata
and configuration tables. The `FactoryVtable` carries `create`, `declare` and `release`; the
update calls of a constructed component cross the management table, and a
factory's owned-state inventory the owned-state table:

| Call | Purity | Returns |
|---|---|---|
| `declare(DeclareRequest)` (`FactoryVtable::declare`) | Pure, no I/O, secrets as placeholders | A `DeclareResponse`: the `InstanceDeclaration` (claims, relational facts, state and runtime fingerprints) or a `ConfigurationRefusal` naming the setting |
| `create(request, control, ServiceBindings)` (`FactoryVtable::create`) | Configuration only; activation and I/O belong to lifecycle operations | The component |
| `assess(UpdateRequest)` (`PluginManagement::assess`, on a constructed component) | Side-effect free; it takes the component's operation slot, so it fails `BUSY` during another operation | An `Assessment`: `unsupported` with a reason, or `supported` at a boundary (`pause`, `stop`, `replace`) with a data policy (`preserve`, `rebootstrap`, `reset`) |
| `apply(ApplyUpdateRequest)` (`PluginManagement::apply`) | An operation at the accepted Pause or Stop boundary | Success, or a failure whose data says `refused`, `failed` or `damaged` |
| `list`, `erase` (`PluginOwnedState`, for a factory declaring `owned_state_inventory`) | Reach the external system with a live component's settings | The orphaned entries those settings reach; the erasure of one |

The claims and when they are checked are in [capabilities](capabilities.md).

An output that gives its input's state as its own is a **state projection**.
The kind declares it in `Capabilities::output_projections` (output → input;
both must be data ports of the kind: "state projection … must name a data
output and a data input (…)"), and each declaration that relays the input's
starting state through that output says so
(`ComponentDescription::with_relayed_starting_state(output, input)`). A relay
outside the kind's projections is a defect, refused by the SDK
(`FactoryMetadata::relays_starting_state`) and again by the Host when it asks
`declare`: "kind … declares a relay it does not project". DrasiLib gives the
output `startingState` only when every producer connected to that input
does. A constructed instance may serve the projection, serve a declared
materialized snapshot (`output_snapshots`) instead, or offer neither; it may
register only declared projections ("state projection … from … was not
declared"). A continuous model gets the `snapshot` bootstrap output only
when one of its `output_snapshots` is not a projection.

A state change of a plugin component (see
[fingerprints](capabilities.md#fingerprints-and-change-marks)) is planned as
a Rebootstrap only when its kind rebuilds its own state and the component
gets a starting state; otherwise it is a Reset. For a kind that cannot
rebuild its state, a Reset disposes the replaced object with
`DisposeReason::Replacement` and `StateIntent::Erase`, so the new one starts
from none of its state; the graph keeps the component's input progress,
output numbering and source progress. The Host decides which kinds rebuild
(`ComponentFactory::supports_state_reconstruction`): a continuous model that
declares `indexed_processing`, `durable_output`, `durable_bootstrap` and
`committed_input_progress`, the capabilities of the SDK's stateful continuous
model runtime (`continuous_model::capabilities`). The query plugin's factory,
as DrasiLib's query factory, also rebuilds the state of a query declared
through DrasiLib's query API (`QueryConfig`). In this repository the kinds
that rebuild are `drasi.continuous-model/query`, `view`, `geometry`,
`stateful-middleware` and `test-keyed-total`; every other plugin kind is
Reset.

Kinds use `<publisher>.<role>/<name>` and must name the factory's role.
`Capabilities::continuous_query` marks a Continuous Query; only a continuous
model may set it. It becomes the descriptor's `continuous_query` flag, not
another role or kind value. Any continuous model may declare query
instrumentation (`Factory::supports_query_instrumentation`) and report query
observations; only a Continuous Query is expected to, and only its missing
observations are refused or logged
([telemetry settings](telemetry.md#profiles-and-settings)).

## Host services

A factory declares each service it needs once, in `Capabilities::services`
(`HostServices`). The Host binds any declared combination together and passes
them to `Factory::create` in `ServiceBindings`; `PluginDefinition::new`
refuses a contradictory declaration or a declared factory-level capability
without its implementation.

| `HostServices` field | `ServiceBindings` / handler | Provides | Roles |
|---|---|---|---|
| `source_admission` | `admission: HostAdmission` | Bounded publication through the source's outgoing journal, with producer sessions and receipts | Single-output source, without `source_progress` |
| `source_progress` | `source_progress: HostSourceProgress` | The saved positions of the source's subscribers, read-only, with subscriptions | Source |
| `output_snapshot_reads` | `output_snapshots: HostOutputSnapshots` | Committed snapshots of other components' outputs | Reaction, continuous model |
| `component_state` | `state: ComponentStateService` | Durable component-scoped key-value state, committed atomically, erased with the component; a source with durable admission keeps it with its admission journal | Source, reaction |
| `credentials` | `credentials: CredentialService` | On-demand credentials from the bound identity resource during an activation; a coordinated source receives the service through its coordinator's `create_source` | Any |
| `activation_credentials` | `Factory::activation_credentials` (`ActivationCredentialEndpoint`); the credentials arrive in `StartContext` and an erasing `DisposeContext` | Credentials resolved for each activation and erasing dispose | Any |
| `bootstrap_coordination` | `Factory::bootstrap_coordination` (`SourceBootstrapCoordination`), which creates a `PluginSourceBootstrapCoordinator`; its `create_source` receives the source's bound `ServiceBindings`, as `Factory::create` does | One source-owned initialization of paired bootstrap providers and catch-up of returning subscribers | Source declaring `source_progress`, without `component_state` ("bootstrap coordination cannot also declare component state") |
| `delivery_reaction` (`External` or `Transactional`) | The component is a `PluginDeliveryReaction` or a `PluginTransactionalDeliveryReaction` | One operation at a time, in order; the graph owns retries. The input's declared guarantee selects the path: an exactly-once input goes through the Host's `DeliveryRunner`, which records each completed operation; an at-least-once input bypasses it and keeps no Host record, so the reaction's destination deduplicates a redelivery by the producer's identity (and a volatile producer's epoch), and a retried input starts again at its first operation | Reaction with `Handled` completion and no snapshot inputs, without `reaction_batching`; `Transactional` also without control or readiness, and only with `onPermanentFailure: stall` |
| `reaction_batching` | `PluginReaction::batching` returns a `PluginReactionBatching` (`policy`, `handle_batch`; `HANDLE_BATCH`) | Input batches the Host collects | Reaction |
| `Capabilities::indexed_processing` | `processing: HostProcessing` | Host-owned indexed processing and scheduling | Continuous model that is not a transaction participant |

`source_progress`, `source_admission` and `output_snapshot_reads` may be left
unbound by a graph; `credentials` is bound only with an identity resource, and
`component_state` only where the Host has storage for it. `delivery_reaction`
and indexed processing are required whenever declared: the graph must bind
their slot. Each service is described
in the [plugin SDK guide](../../components/plugin-sdk/README.md#host-services).

The Host enforces a delivery reaction's `onPermanentFailure`, and each of
these fails the node terminally
([errors](errors.md#failure-kinds)):

- A transactional delivery reaction supports only `stall`: its operation
  commits in the runner's transaction, which cannot record a skip. One that
  declares `skip` fails when it is built: "a transactional delivery reaction
  supports only onPermanentFailure: stall".
- Under `skip`, the reaction settles an undeliverable operation itself
  (recording the skip with its destination progress) and reports it as
  `DeliveryFailureClass::Skipped`; for an exactly-once input the
  `DeliveryRunner` records it as completed. A permanent failure it did not
  settle as skipped fails the node:
  "delivery reaction could not settle this undeliverable operation as
  skipped; its delivery progress must be repaired before more input".
- Under `stall`, a reported skip fails the node: "delivery reaction settled a
  skip although it declares onPermanentFailure: stall".

The Host adds the storage-service requirements for the slots it serves:
`indexedState` for `processing`, `keyValueState` for `state`,
`source_progress`, `input_progress` and `delivery`. It adds them to the kind's
lists (the `delivery` requirement to `requires`, the others to `mayRequire`)
and to each declaration while the slot is bound. The `delivery` slot also
requires `persistence`. Admission binds a journal; DrasiLib checks that
journal's store instead. See the [complete M1.h mapping](capabilities.md#state-store-services-and-slot-requirements).

## SDK traits by role

A plugin crate uses `drasi-plugin-sdk` for Drasi interfaces.
`drasi_plugin_sdk::prelude` imports the common set,
`drasi_plugin_sdk::contracts` the shared messages and
codecs, and `drasi_plugin_sdk::types` the graph values. The Host adapts these
traits to the [in-process component contract](component-contract.md).

Shared protocol, authentication and domain libraries are allowed, preserving
[plugin dependency isolation](../../components/PLUGINS.md#plugin-dependencies);
they do not replace the SDK or introduce a DrasiLib or Host SDK dependency.

| Role | Factory | Component traits | Optional handlers |
|---|---|---|---|
| Source | `Factory` | `PluginComponent` + `PluginSource` | `SourceRereadCheck`, `SourceSchemaReader`, output readers (`OutputReaders`), `PluginManagement` |
| Continuous model | `Factory` | `PluginComponent` + `PluginContinuousModel`; a step of a `drasi.continuous-model/transaction` also `TransactionalComponent` | `PluginInputBindings`, `BootstrapInput` (`PluginBootstrapInput` / `PluginDurableBootstrapInput`), `PluginDurableOutput`, `PluginContinuations`, `PluginWakeups`, output readers, `PluginManagement` |
| Reaction | `Factory` | `PluginComponent` + `PluginReaction`; a delivery reaction instead `PluginDeliveryReaction` (`PluginComponent` + `DeliveryHandler`) or `PluginTransactionalDeliveryReaction` | `PluginReactionBatching`, `SnapshotReader` for each snapshot input, `PluginInputBindings`, `PluginManagement` |
| Service | `Factory` | `PluginComponent` + `PluginService` | `PluginManagement` |
| Bootstrap provider | `BootstrapFactory` (unpaired, pure `describe`), or the concrete `PairedBootstrapFactory` for a source's pairing protocol; each is published as a `BootstrapFactoryEntry` | `QuiescentBootstrapProvider` or `DurableBootstrapProvider` | — |
| Secret store | `SecretStoreFactory` | `SecretStore` | — |
| Identity provider | `IdentityProviderFactory` | `IdentityProvider` | — |
| State store | `StateStoreFactory` (SDK feature `state-stores`) | `drasi_core::graph::StateStore`; static only, refused by a shared-library export ("state stores are static-only; register the plugin in process") | — |

What each trait requires, and what its optional methods do by default:

| Trait | Required | Optional, and its default |
|---|---|---|
| `Factory` | `metadata`, `configuration`, `declare`, `create` | `activation_credentials`, `bootstrap_coordination`, `owned_state_inventory`: `None`, and present exactly when declared; `supports_query_instrumentation`: `false`, and only a continuous model may return `true` ("query instrumentation requires a continuous model") |
| `PluginComponent` | `descriptor`, `configuration`, and the six lifecycle hooks `initialize`, `start`, `pause`, `resume`, `stop`, `dispose` | `management`, `input_bindings`, `input_position_policy`: `None`; `output_readers`: none registered |
| `PluginSource` | `next` (`None` means permanently exhausted) | `source_schema_reader`, `recovery_reader`, `replay_retention`, `reread_check`: `None` |
| `PluginContinuousModel` | `transform` | `bootstrap_input`, `durable_output`, `continuations`, `wakeups`: `None`; `delivery_completed`: does nothing (a model without durable output retains nothing to trim) |
| `PluginReaction` | `completion`, `handle` | `batching`: `None` (one input at a time); `snapshot_reader`: `None` |
| `PluginContinuations` | `has_pending_emissions`, `continue_transform` | — |
| `PluginWakeups` | `wakeup_source` (read once, at construction), `on_wakeup` | — |
| `PluginReactionBatching` | `policy` (`None`: this configuration receives inputs one at a time), `handle_batch` | — |
| `PluginService` | `run` | — |
| `PluginInputBindings`, `PluginManagement`, `PluginDurableOutput`, `SourceRereadCheck` | `bind_inputs`; `assess`, `apply`; `delivery_completed`, `resume_delivery`; `can_reread` | — |
| `TransactionalComponent` | `transaction_input_schema`, `transaction_output_schema`, `transform_in_transaction` | — |
| `PluginTransactionalDeliveryReaction` | `handle` (one operation, written only through the borrowed `HostTransactionContext`) | — |
| `PluginDurableBootstrapInput` | `reset_bootstrap`, and `PluginBootstrapInput`'s `bootstrap_status`, `bootstrap`, `bootstrap_completed` | `begin_rebuild`: declines (`false`), so the Host resets the input and reads a fresh snapshot, as its recovery policy allows |
| `continuous_model::ContinuousModelUpdates<State>` (from `ContinuousModelLogic::updates`: `None` by default, and present exactly when the factory declares management, `continuous_model::capabilities(true)`) | `plan_update`, `apply_update` (returns the retained output capacity the new configuration needs) | — |
| `BootstrapFactory` | `metadata`, `describe`, `create` | — |
| `SourceBootstrapCoordination` | `create_bootstrap_coordinator(request, progress)`: builds the source's coordinator from its port view | — |
| `PluginSourceBootstrapCoordinator` | `protocol`; `create_source(request, control, live, services)`, which builds the source with its bound Host services, on-demand credentials included when declared and bound; `open`, a paired provider for one subscriber; `stop` | `catches_up`: `false`; `open_catch_up`: refuses (`CatchUpFailure::Unsupported`) |
| `PairedBootstrapFactory` | A concrete type (`PairedBootstrapFactory::new(name, protocol)`) with `metadata`, `describe` and `create_with_source_bootstrap`; it takes no configuration | — |
| `QuiescentBootstrapProvider` | `snapshot`, `stop` | — |
| `DurableBootstrapProvider` | `recovery_reader`, `prepare`, `has_pending_snapshot`, `snapshot`, `complete_snapshot`, `completion_state`, `stop` | — |
| `SecretStoreFactory`, `IdentityProviderFactory` | `metadata`, `create` | `validate`: accepts |
| `SecretStore`, `IdentityProvider` | `get_secret`, `get_credentials` | `open`, `close`: succeed |
| `StateStoreFactory` | `metadata`, `durability(&configuration)`, `create` | `validate`: accepts. What a store provides follows from its durability: `declare` is a method of `dyn StateStoreFactory` that no factory overrides, returning `state_store_claims(durability)` |

A capability's handler exists exactly when the factory declares the
capability. The factory-level handlers (`activation_credentials`,
`bootstrap_coordination`, `owned_state_inventory`) are checked when the plugin
definition is built. A component's own handlers are checked when it is
constructed, which fails if one differs from the declaration in either
direction: management, input bindings, the bootstrap input, durable output,
continuations, wakeups, reaction batching, the re-read check, the control
handler and the snapshot readers (for example "continuation handler does not
match its declared capability").

Bootstrap factories are published with `PluginDefinition::new_with_bootstrap`
or `with_bootstrap_factories`, as `BootstrapFactoryEntry` values: `Unpaired`
for a `BootstrapFactory` and `Paired` for a `PairedBootstrapFactory`
(`.into()` converts an `Arc` of either). An unpaired factory whose metadata
declares a pairing is refused ("bootstrap factory … declares a pairing only a
PairedBootstrapFactory serves"). `BootstrapFactoryMetadata::new(name, &schema)`
also fills `details`, the fields' descriptions, which are published with the
metadata and in the definition schema; every field must be described and lowerCamelCase ("bootstrap
factory … does not describe configuration field …"). A paired provider serves
the subscriber whose progress it is bound to, checked once when the source's
coordinator opens it (`SubscriberScope::of_subscriber`); a provider has no
scope check of its own. A provider's `stop` can use
`drasi_contracts::runtime::workers::SnapshotWorker::stop()` (or
`stop_within(timeout)`), which cancels the run, joins its worker and returns
only a failure of stopping: a worker still running at the timeout, kept for a
later stop. The run's own failure was reported when it happened.

Provider factories are published with `PluginDefinition::with_providers` (or
`new_with_providers`) and described by `ProviderFactoryMetadata`
(`ResourceRole` `secretStore`, `identityProvider` or `stateStore`); the
`ProviderFactory` and `providers` names cover all three resource roles.
`ProviderFactoryMetadata::new` declares the role's kind lists
(`KindCapabilities::secret_store()`, `identity_provider()`, `state_store()`);
lists whose `provides` differ from the role's are refused ("provider factory …
must provide exactly … as a … kind"). A secret store or identity provider
serves 16 requests at once unless it sets `with_max_concurrency(n)`, 1 to 64;
a state store declares none and is refused if it does ("state store factory …
declares a request concurrency; state stores have none"). A request before the
provider's OPEN succeeds is refused with `PROTOCOL` ("provider requests are
refused until OPEN succeeds").

A stateful continuous model built on the SDK's runtime declares
`continuous_model::capabilities(manages_updates)` and
`continuous_model::kind_capabilities()`, and publishes the runtime's six
shared options with `continuous_model::configuration_fields(OutputRetention {
default, live })`: `bootstrap`, `volatile` and `publication` (derived
settings), `recovery` and `resetConfiguration` (`runtime`), and
`outboxCapacity`, with its published default (`OutputRetention::default()`:
1), a minimum of 1, and `live` when an in-place update can raise it, otherwise
`runtime`. The factory's own parsing skips these names (`OPTION_FIELDS`).

`lifecycle::ActivationScope` owns an activation's workers. A worker it spawns
(`spawn`) keeps the component's telemetry scope. An error the worker returns
before Stop begins, or its panic, is reported when it happens, as a retryable
failure of the activation (through the instance's `WORKER_FAILURE`; without a
Host it is logged), and Stop does not report it again. `stop` fails only for
an error a worker returns while stopping (terminal) or a worker still running
at the deadline (retryable; the workers are kept for a retried Stop).

The standards list what each role must meet:
[sources](../../components/sources/STANDARD.md),
[bootstrap providers](../../components/bootstrap-providers/STANDARD.md),
[continuous models](../../components/continuous-models/STANDARD.md),
[reactions](../../components/reactions/STANDARD.md),
[services](../../components/services/STANDARD.md),
[secret stores](../../components/secret_stores/STANDARD.md),
[identity providers](../../components/identity-providers/STANDARD.md) and
[state stores](../../components/state-stores/STANDARD.md). Each role's
conformance kit checks a plugin against its contract
([Test a plugin](#test-a-plugin)).

A plugin records spans through `tracing`, which become children of the
operation's span, and metrics through `ScopedMetricEmitter::current()` within
an operation (`drasi_plugin_sdk::telemetry`); names, labels and limits are in
[Telemetry: plugin metrics](telemetry.md#plugin-metrics) and
[spans](telemetry.md#spans). A plugin can also publish Rust settings structs
generated from its schemas (`drasi_plugin_sdk::settings::{generate, check}`;
[settings structs](plugins.md#settings-structs)).

## Service and provider limits

The bounds the Host services and providers enforce. A request beyond a limit
is refused.

| Service | Limit |
|---|---|
| Component state (`component_state`, `ComponentState`) | Keys 256 bytes; values 1 MiB; 1,024 entries and 16 MiB per component; 1,024 mutations per commit (`drasi_contracts` `MAX_STATE_*`) |
| Scheduled processing (`HostProcessingContext`) | Keys 256 bytes; payloads 64 KiB; 4,096 outstanding requests; 1 MiB of encoded scheduling state (`MAX_SCHEDULED_*`) |
| Bootstrap initialization state (`BootstrapState`) | 1 through 65,536 bytes (`MAX_BOOTSTRAP_STATE_BYTES`) |
| Bootstrap completion (`BootstrapMarker`) | At most 256 watermarks (`MAX_BOOTSTRAP_SESSION_WATERMARKS`), and the whole marker, with its state and each watermark's position and producer identity, encoded within 2,162,688 bytes (`MAX_BOOTSTRAP_COMPLETION_BYTES`); the sender refuses a larger one ("bootstrap completion encodes to more than … bytes"), so the sender fails rather than its subscriber |
| Source transactions | Transaction IDs 1 through 256 bytes; opaque commit positions 1 through 65,536 bytes (`MAX_SOURCE_POSITION_BYTES`) |
| A transaction group | One processor and at most 256 active journals |
| `CompositeBootstrapProvider` | 1 through 32 distinct providers (`MAX_COMPOSITE_BOOTSTRAP_PROVIDERS`); their initialization state in one record within 65,536 bytes; at most 256 distinct watermarks (`MAX_COMPOSITE_BOOTSTRAP_WATERMARKS`) |
| Credentials (`credentials`) | A `CredentialRequest` has at most 32 properties, with keys of letters, digits, `.`, `_` and `-` (128 bytes) and values of 4,096 bytes; at most four requests per component in flight (`MAX_CREDENTIAL_REQUESTS`); each credential field 64 KiB |
| Provider requests | A secret store or identity provider serves up to `max_concurrency()` at once: 16 unless its metadata sets `with_max_concurrency(n)`, at most 64 (`MAX_PROVIDER_CONCURRENCY`). A state store declares none (`max_concurrency()` reads 1). Each request is bounded by a 30-second deadline (`PROVIDER_DEADLINE`), and a request before OPEN succeeds is refused |
| Secret stores | A secret name is 1 to 1,024 bytes without control characters; a `SecretValue` holds at most 64 KiB |

The developer guide teaches each service:
[component state](../../lib/docs/developer-guide/README.md#use-other-storage-services-for-their-intended-purpose),
[bootstrap state](../../lib/docs/developer-guide/README.md#persist-external-initialization-intent),
[combined bootstrap](../../lib/docs/developer-guide/README.md#combine-initial-data-from-multiple-inputs),
[source transactions](../../lib/docs/developer-guide/README.md#keep-a-source-commit-together),
[transaction groups](../../lib/docs/developer-guide/README.md#commit-a-producer-and-its-journals-together),
[credentials](../../lib/docs/developer-guide/README.md#supply-credentials-to-a-component),
[scheduled processing](../../lib/docs/developer-guide/README.md#choose-the-stateful-runtime-and-indexed-processing)
and [providers](../../lib/docs/developer-guide/README.md#know-what-a-provider-is).

## Loading

| Item | Value |
|---|---|
| Directory scan | `PluginLoader` with `PluginLoaderConfig { plugin_dir, file_patterns }`; `load_all` returns a `PluginLoadBatch` of the loaded plugins and of each failed file with its error |
| Default file patterns | `libdrasi_*`, `drasi_*` (`DEFAULT_PLUGIN_FILE_PATTERNS`, `default_plugin_file_patterns()`) |
| Library extensions loaded | `.dylib`, `.so`, `.dll`; `.rlib`, `.rmeta` and `.d` beside them are ignored |
| Two shared libraries with one base name | Refused as ambiguous: "Plugin … has ambiguous shared-library candidates: …" |
| One file | `drasi_host_sdk::loader::load_plugin_from_path`, `PluginLoader::load_plugin` or `drasi_host_sdk::plugins::load` |
| Filename to repository reference | `plugin_reference_from_filename`: the complete package suffix becomes `plugin/<metadata.name>`, never a component kind |
| Local registry search and resolution | `LocalDirRegistry` uses those repository references; `plugin/source-*` does not match the multi-role `plugin/mock` library |
| Registration | `PluginRegistry::register_plugin`, then `factory_registry()` and `query_factory()` for the DrasiLib builder, or the whole registry with `DrasiLibBuilder::with_plugins` |
| Plugin I/O runtime workers | `DRASI_PLUGIN_WORKERS_<PLUGIN_ID>` (the plugin ID in upper case, every character other than an ASCII letter or digit replaced by `_`), else `DRASI_PLUGIN_WORKERS`, else `PluginDefinition::with_io_workers` (at most 64), else 1. An environment value outside 1 to 64 is ignored with a warning |

A library is refused, before the Host calls its plugin entry, with one of these
errors:

| Refusal | Cause |
|---|---|
| "unsupported plugin ABI: … does not export the Drasi plugin ABI 0.1.0" (`load_plugin_from_path`); "library does not export the Drasi plugin ABI" (`plugins::load`) | The library exports none of the plugin symbols |
| "plugin metadata symbol is missing", "plugin entry symbol is missing" | A partial plugin |
| "library does not export the … table"; "incompatible or incomplete … extension" | An extension table is missing, or lacks a required callback |
| "incompatible plugin ABI header: found …, expected … (ABI 0.1.0); rebuild the plugin against this host's ABI" | A table of another ABI family, major or minor |
| "incompatible plugin ABI header: table size … does not match this build's … for ABI 0.1.0; the plugin was built from a different revision of the ABI and must be rebuilt" | The same version with another table layout |
| "unsupported plugin ABI or wire format" | The metadata declares another ABI version or wire version |
| "plugin target mismatch: expected …, got …" | The library was built for another target triple |
| "plugin definition failed: …" | The plugin's `plugin()` definition returned an error or panicked |
| "unsupported plugin ABI version: host=…, binary=…" | Registry resolution or download found another ABI in the binary's marker |

Verifying signatures and resolving published plugins from an OCI registry are
separate steps (Host SDK features `registry` and `fetcher`); see the
[Host SDK guide](../../components/host-sdk/README.md#oci-registry-and-signature-verification).

## Test a plugin

`drasi_plugin_sdk::testing` (feature `test-support`) has a conformance kit for
each role. A kit builds a plugin's components through its factory as the Host
does, binds test doubles for the Host services the factory declares, and runs
standard scenarios against them. Each role's standard lists its kit's
scenarios and the rules a plugin's own tests cover:

| Role | Kit | Scenarios and rules | Reference plugin |
|---|---|---|---|
| Source | `SourceConformance`, with a `SourceProbe` | [Sources: Tests](../../components/sources/STANDARD.md#tests) | `drasi-source-sqlite` |
| Bootstrap provider | `BootstrapConformance` (unpaired); `PairedBootstrapConformance` (paired), run in the source's crate or, against its own factory, in the bootstrap crate | [Bootstrap providers: Tests](../../components/bootstrap-providers/STANDARD.md#tests) | `drasi-bootstrap-provider-sqlite` (`sqlite-snapshot`) and `drasi-bootstrap-provider-http`; the paired kit in `drasi-source-sqlite` and `drasi-bootstrap-provider-github` |
| Continuous model | `ContinuousModelConformance`, with a `ModelProbe` | [Continuous models: Tests](../../components/continuous-models/STANDARD.md#tests) | `drasi-continuous-model-arithmetic`; `drasi-continuous-model-query` for a stateful model |
| Reaction | `ReactionConformance`, with a `ReactionProbe` | [Reactions: Tests](../../components/reactions/STANDARD.md#tests) | `drasi-reaction-http` |
| Service | `ServiceConformance` | [Services: Tests](../../components/services/STANDARD.md#tests) | The kit's own test (`a_service_passes_the_kit`); this repository has no service plugin |
| State store | `StateStoreConformance` (also feature `state-stores`) | [State stores: Tests](../../components/state-stores/STANDARD.md#tests) | `drasi-state-store-rocksdb` |
| Secret store | `secret_store_conformance` | [Secret stores: Tests](../../components/secret_stores/STANDARD.md#tests) | `drasi-secret-store-file` |
| Identity provider | `identity_conformance` | [Identity providers: Tests](../../components/identity-providers/STANDARD.md#tests) | `drasi-identity-provider-test-fixture` |

### Linked construction

The source, reaction, continuous model and service kits construct each
object in the graph scope `testing::host::scope()` (instance
`conformance-instance`, graph `conformance-graph`, generation 1), with each
declared Host service that has a double bound to it
([Host service doubles](#host-service-doubles)). With
`activation_credentials` bound, `activation_credential_context(&request)` must
succeed from the configuration alone, and the credentials reach every Start
and every erasing Dispose. A source that declares `bootstrap_coordination` is
built through its coordinator: the factory's `bootstrap_coordination()`
endpoint creates the coordinator from the source's progress, the coordinator
builds the source with the bound services, and the kit stops the coordinator
once the source's Dispose succeeds.

Every linked construction checks the factory and the object against the
declaration, as the SDK checks a plugin definition and each component it
constructs ([SDK traits by role](#sdk-traits-by-role)):

| Subject | Check |
|---|---|
| Factory | `activation_credentials()` is present exactly when `activation_credentials` is declared, and `bootstrap_coordination()` exactly when `bootstrap_coordination` is |
| Every component | The control handler is present exactly when `control` is declared, `management()` exactly when `management` is, and `input_bindings()` exactly when `input_binding_updates` is. `configuration()` passes the factory's schema |
| Source | `reread_check()` is present exactly when `reread_check` is declared. With source progress bound, `recovery_reader()` returns that progress; without it, `None` |
| Reaction | `completion()` is the declared completion. `batching()` is present exactly when `reaction_batching` is declared, and a policy it gives passes `ReactionBatching::validate`. `snapshot_reader(port)` is present exactly for the declared snapshot inputs |
| Continuous model | The bootstrap input handler (quiescent, bounded or durable) matches the declared bootstrap input. `durable_output()`, `continuations()` and `wakeups()` are present exactly when declared. The object is `Component::Transactional` exactly when `transactional` is declared |

### Host service doubles

`TestHost` holds the kits' Host service doubles and binds those the factory
declares. Each double serves the service's own ABI table, so a component reads
it through the same `HostSourceProgress`, `HostAdmission`,
`ComponentStateService` and `CredentialService` it reads the Host's through.
Against the [Host services](#host-services) table:

| `HostServices` field | What `TestHost` binds | Left unbound with |
|---|---|---|
| `source_admission` | A new `TestAdmission` on the configuration's `stream` setting (`conformance` when it has none) | `OptionalService::SourceAdmission` |
| `source_progress` | `host_source_progress` over the `with_progress` view, or over the source's own `TestSourceProgress::port_view(GRAPH, id)` | — (always bound when declared) |
| `output_snapshot_reads` | Nothing | — |
| `component_state` | The `TestComponentState` that every component the `TestHost` builds shares | `OptionalService::ComponentState` |
| `credentials` | An on-demand credential service that answers every request with the `TestHost`'s credentials | `OptionalService::Credentials` |
| `activation_credentials` | The `TestHost`'s credentials, handed to every Start and every erasing Dispose | `OptionalService::ActivationCredentials` |
| `bootstrap_coordination` | Construction through the source's coordinator | `OptionalService::BootstrapCoordination` |
| `delivery_reaction` | Nothing: the reaction kit refuses a delivery reaction, which runs through the Host's delivery runner | — |
| `reaction_batching` | Nothing: the reaction returns the batch handler, which the reaction kit's `batching` scenario drives | — |
| `Capabilities::indexed_processing` | Nothing: the continuous model kit refuses such a factory, except in `stateful_declaration`, which checks its declaration | — |

`OptionalService` leaves unbound a service that a graph definition may omit
although the factory declares it, as the Host does for a definition without an
admission journal, a `state` store, an identity resource, or a paired provider
on the source's `bootstrap` input.

| `TestHost` item | Effect |
|---|---|
| `TestHost::default()` | Binds every service the factory declares. The credentials are `Credentials::UsernamePassword` with the username `conformance` and the password `conformance-secret` |
| `without(service)` | Leaves the `OptionalService` unbound |
| `with_progress(view)` | Binds `view` as the progress of every source it builds, instead of the source's own `TestSourceProgress` |
| `with_credentials(credentials)` | Hands out `credentials` for activation and on-demand requests |
| `credentials()`, `component_state()`, `admission()`, `progress_view(id)` | The credentials it hands out, the shared `TestComponentState`, the `TestAdmission` bound to the source it built last (if any), and the progress view a source with this ID reads |

The source, reaction, service and unpaired bootstrap provider kits take
another `TestHost` with `with_host(host)`; the bootstrap provider kit uses it
for the subscriber's progress.

| Double | Behavior |
|---|---|
| `TestSourceProgress` | A source's port view kept by a test. `port_view(graph, source)` starts ready, admitting, recovered, bootstrap complete and persistent, with no saved position and the source's history held; `with_snapshot(graph, source, snapshot)` starts at `snapshot`. `view()` returns the `SourceProgressView` a source reads, `publish(snapshot)` publishes a new snapshot to every subscription, and `current()` returns the current one. `host_source_progress(view)` serves any view as a `HostSourceProgress` |
| `TestAdmission` | Admission that records every input it admits in order (`admitted()`) and every failure the source reports (`failures()`). It keeps producer sessions, consecutive sequences and receipts as the Host's journal does: it refuses an unknown or expired producer session (`SessionExpired`), a sequence other than the next one (`Sequence`) and a retained sequence admitted again with another payload (`PayloadConflict`), and returns the receipt of one admitted again with the same payload. It commits the state mutations admitted with an input into the shared `TestComponentState` |
| `TestComponentState` | Component state in memory. Each commit applies all of its mutations or none, within the bounds the SDK checks. `values()` returns the committed values by key |
| `TestTransaction` | An in-memory Host transaction for a transactional model's `transform_in_transaction`: values and element images by key, kept across the steps that share it. `new(&step)` for the step's `ComponentId`, `context()` (the step's `HostTransactionContext`), `value(key)`, `element(reference)`, and `close()`, after which every request fails as closed |
| `identity_credential_service(provider)` | An on-demand `CredentialService` that an `IdentityProvider` answers, as the Host's bound identity does: a provider error reaches the component as the `CredentialError` of its reason. Bound as `ServiceBindings::credentials`, it tests a component's renewal against an identity provider, such as the test identity provider |
| `TestBootstrapState` | The subscriber's `BootstrapState` for a durable bootstrap provider, in memory. `persistent()` is the empty state of a persistent subscriber (`StorageDurability::LOCAL_PROCESS_RESTART`); `current()` returns the state written last |

### Shared constants and helpers

| Item | Meaning |
|---|---|
| `DISPOSE_MATRIX` | The six `(DisposeReason, StateIntent)` pairs the Host requests: `(Shutdown, Preserve)`, `(Removal, Preserve)`, `(Removal, Erase)`, `(Replacement, Preserve)`, `(Replacement, Erase)` and `(InitializationFailure, Preserve)`. An erasing replacement is the replacement of a reset. A kit's `dispose_matrix` scenario disposes a fresh, initialized object with each pair |
| `SETTLE` | 300 milliseconds: how long an accepted offer may take to reach a source's output after the source runs again, and how long a kit waits to see that nothing arrives. The service kit runs `run` for at most this long before it drops the future |
| `STEP_TIMEOUT` | 10 seconds: the bound for each awaited step ("conformance step `…` timed out") |
| `declared_declaration(factory, request)` | The `InstanceDeclaration` a factory makes for a `CreateRequest`, checked as the SDK checks every declaration (`checked_declaration`). A refused configuration or a defect is an error; `declared_fingerprints` returns its fingerprints, and `change_class` the `FingerprintChange` between two configurations' declarations |

### Linked and loaded runs

`SourceConformance::new` and `ReactionConformance::new` wrap a linked factory
(`LinkedTarget`), and their `with_target(target, …)` takes any
`ConformanceTarget`. The Host SDK's
`drasi_host_sdk::plugins::conformance::LoadedTarget` (Host SDK feature
`test-support`) is one: `LoadedTarget::load(path, kind)` loads a built
dynamic library and drives the kind's components through
`PluginComponentProxy`, so every hook, envelope and error crosses the C ABI. A
loaded run binds no Host service and no scope, so a component that needs a
Host service runs linked. It acknowledges a repeated, completed transition (a
second Start) instead of refusing it, hands over no batch, and has no linked
factory, so `apply` and `batching` run linked only. The kit's construction
checks run on linked constructions; a loaded component gets the SDK's own
check when the exported library constructs it. The other kits run linked
only; the secret store and identity provider kits drive the exported
providers extension of a `PluginDefinition` in process.

A custom target implements `ConformanceTarget`: `metadata`,
`configuration_details`, `fingerprints`, `create_source` and
`create_reaction` are required; `create_bound_source` and
`create_bound_reaction` default to the unbound constructors, `linked_factory`
to `None`, and `acknowledges_repeated_transitions` to `false`.
