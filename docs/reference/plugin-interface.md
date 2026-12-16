# Plugin interface

A plugin is a crate that publishes one `PluginDefinition`: a set of factories
built with `drasi-plugin-sdk`. A host links it statically
(`PluginLibrary::from_definition`) or loads it as a shared library through the
**plugin ABI**, a set of versioned C tables in `drasi-plugin-abi`. Both paths
go through the same tables and register the same factories; state stores are
the exception, linked statically only. This page lists
the ABI's symbols, versions and limits, the payload format, the Host services
a factory can declare, and the SDK traits each plugin role implements.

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

The component operation codes (`START`, `NEXT`, `TRANSFORM`, `HANDLE`, ...,
`INITIALIZE` 24, `DISPOSE` 25, `RESUME` 26, `APPLY` 28) and their requests are
listed in the [plugin ABI guide](../../components/plugin-abi/README.md#lifecycle-and-update-management).

## Factories

A factory's `FactoryMetadata` declares its implementation identity (the
[factory kind](../identifiers.md#factory-kinds)), role, configuration version
and schema, ports, reaction completion, `Capabilities`, its kind's four
capability lists and its fingerprint version. The Host reads `Factory::metadata`
and `Factory::configuration` once, through the metadata and configuration
tables. The `FactoryVtable` carries `create`, `declare` and `release`; the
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
another role or kind value.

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
| `credentials` | `credentials: CredentialService` | On-demand credentials from the bound identity resource during an activation | Any |
| `activation_credentials` | `Factory::activation_credentials` (`ActivationCredentialEndpoint`); the credentials arrive in `StartContext` and an erasing `DisposeContext` | Credentials resolved for each activation and erasing dispose | Any |
| `bootstrap_coordination` | `Factory::bootstrap_coordination` (`SourceBootstrapCoordination`), which creates a `PluginSourceBootstrapCoordinator` | One source-owned initialization of paired bootstrap providers and catch-up of returning subscribers | Source declaring `source_progress`, without `component_state` or `credentials` |
| `delivery_reaction` (`External` or `Transactional`) | The component is a `PluginDeliveryReaction` or a `PluginTransactionalDeliveryReaction` | One operation at a time, in order; the graph owns retries. The input's declared guarantee selects the path: an exactly-once input goes through the Host's `DeliveryRunner`, which records each completed operation; an at-least-once input bypasses it and keeps no Host record, so the reaction's destination deduplicates a redelivery by the producer's identity (and a volatile producer's epoch), and a retried input starts again at its first operation | Reaction with `Handled` completion and no snapshot inputs, without `reaction_batching`; `Transactional` also without control or readiness, and only with `onPermanentFailure: stall` |
| `reaction_batching` | `PluginReaction::batching` and `handle_batch` (`HANDLE_BATCH`) | Input batches the Host collects | Reaction |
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

A plugin crate depends on `drasi-plugin-sdk` alone; `drasi_plugin_sdk::prelude`
imports the common set, `drasi_plugin_sdk::contracts` the shared messages and
codecs, and `drasi_plugin_sdk::types` the graph values. The Host adapts these
traits to the [in-process component contract](component-contract.md).

| Role | Factory | Component traits | Optional handlers |
|---|---|---|---|
| Source | `Factory` | `PluginComponent` + `PluginSource` | `SourceRereadCheck`, `SourceSchemaReader`, output readers (`OutputReaders`), `PluginManagement` |
| Continuous model | `Factory` | `PluginComponent` + `PluginContinuousModel`; a step of a `drasi.continuous-model/transaction` also `TransactionalComponent` | `PluginInputBindings`, `BootstrapInput` (`PluginBootstrapInput` / `PluginDurableBootstrapInput`), `PluginDurableOutput`, `WakeupSource`, output readers, `PluginManagement` |
| Reaction | `Factory` | `PluginComponent` + `PluginReaction`; a delivery reaction instead `PluginDeliveryReaction` (`PluginComponent` + `DeliveryHandler`) or `PluginTransactionalDeliveryReaction` | `SnapshotReader` for each snapshot input, `PluginInputBindings`, `PluginManagement` |
| Service | `Factory` | `PluginComponent` + `PluginService` | `PluginManagement` |
| Bootstrap provider | `BootstrapFactory` (pure `describe`); `PairedBootstrapFactory` for a source's pairing protocol | `QuiescentBootstrapProvider` or `DurableBootstrapProvider` | — |
| Secret store | `SecretStoreFactory` | `SecretStore` | — |
| Identity provider | `IdentityProviderFactory` | `IdentityProvider` | — |
| State store | `StateStoreFactory` (SDK feature `state-stores`) | `drasi_core::graph::StateStore`; static only, refused by a shared-library export ("state stores are static-only; register the plugin in process") | — |

What each trait requires, and what its optional methods do by default:

| Trait | Required | Optional, and its default |
|---|---|---|
| `Factory` | `metadata`, `configuration`, `declare`, `create` | `activation_credentials`, `bootstrap_coordination`, `owned_state_inventory`: `None`, and present exactly when declared; `supports_query_instrumentation`: `false` |
| `PluginComponent` | `descriptor`, `configuration`, and the six lifecycle hooks `initialize`, `start`, `pause`, `resume`, `stop`, `dispose` | `management`, `input_bindings`, `input_position_policy`: `None`; `output_readers`: none registered |
| `PluginSource` | `next` (`None` means permanently exhausted) | `source_schema_reader`, `recovery_reader`, `replay_retention`, `reread_check`: `None` |
| `PluginContinuousModel` | `transform` | `bootstrap_input`, `durable_output`, `wakeup_source`: `None`; `has_pending_emissions`: `false`; `delivery_completed`: succeeds; `continue_transform`, `on_wakeup`: fail |
| `PluginReaction` | `completion`, `handle` | `batching`: `None` (one input at a time); `snapshot_reader`: `None`; `handle_batch`: fails |
| `PluginService` | `run` | — |
| `PluginInputBindings`, `PluginManagement`, `PluginDurableOutput`, `SourceRereadCheck` | `bind_inputs`; `assess`, `apply`; `delivery_completed`, `resume_delivery`; `can_reread` | — |
| `TransactionalComponent` | `transaction_input_schema`, `transaction_output_schema`, `transform_in_transaction` | — |
| `PluginTransactionalDeliveryReaction` | `handle` (one operation, written only through the borrowed `HostTransactionContext`) | — |
| `PluginDurableBootstrapInput` | `reset_bootstrap`, and `PluginBootstrapInput`'s `bootstrap_status`, `bootstrap`, `bootstrap_completed` | `begin_rebuild`: declines (`false`) |
| `BootstrapFactory` | `metadata`, `describe`, `create` | `create_with_source_bootstrap`: fails; only a paired factory is asked |
| `SecretStoreFactory`, `IdentityProviderFactory` | `metadata`, `create` | `validate`: accepts |
| `SecretStore`, `IdentityProvider` | `get_secret`, `get_credentials` | `open`, `close`: succeed |
| `StateStoreFactory` | `metadata`, `create` | `validate`: accepts; `declare`: claims nothing beyond the kind's `provides` |

A capability's handler exists exactly when the factory declares the
capability. Provider factories are published with
`PluginDefinition::with_providers` (or `new_with_providers`) and described by
`ProviderFactoryMetadata` (`ResourceRole` `secretStore`, `identityProvider` or
`stateStore`); the `ProviderFactory` and `providers` names cover all three
resource roles. The standards list what each role must meet:
[sources](../../components/sources/STANDARD.md),
[bootstrap providers](../../components/bootstrap-providers/STANDARD.md),
[continuous models](../../components/continuous-models/STANDARD.md),
[reactions](../../components/reactions/STANDARD.md),
[services](../../components/services/STANDARD.md),
[secret stores](../../components/secret_stores/STANDARD.md),
[identity providers](../../components/identity-providers/STANDARD.md) and
[state stores](../../components/state-stores/STANDARD.md).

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
| Provider requests | Concurrent up to the factory's `max_concurrency`: 16 unless its metadata sets it, at most 64 (`MAX_PROVIDER_CONCURRENCY`); each bounded by a 30-second deadline (`PROVIDER_DEADLINE`) |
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
