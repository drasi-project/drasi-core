# Plugin interface

A plugin is a crate that publishes one `PluginDefinition`: a set of factories
built with `drasi-plugin-sdk`. A host links it statically
(`PluginLibrary::from_definition`) or loads it as a shared library through the
**plugin ABI**, a set of versioned C tables in `drasi-plugin-abi`. Both paths
go through the same tables and register the same factories. This page lists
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
before any other field is read. While the major is 0, a host accepts only its
own major and minor, and the table size must match that minor's layout. From
1.0 a host accepts the same major with an older or equal minor, and tables grow
only by appending fields. Anything else, and a library without the plugin ABI,
is refused before any callback runs ("unsupported plugin ABI").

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

`cargo run -p xtask -- list-plugins` lists the declared plugins. Publication
and registry resolution read `abi-version` and the binary marker, never the
package version. Static builds leave `dynamic-plugin` off, so a host linking
several plugins has no duplicate symbols.

`name` is the published plugin name, not a kind. For package
`drasi-reaction-log` it is `reaction-log`. Published `metadata.json` records
`package` (Cargo package) and `name` (published name); OCI uses
`io.drasi.plugin.name`, registry path `<registry>/plugin/<name>` and
directory tag `plugin.<name>`. Packages named `drasi-<role>-<name>` may
register only kinds of that role; a multi-role library uses a role-free
package such as `drasi-mock`. The SDK and host validate this with
`check_package_role`; neither infers a kind from the package.

## Exported symbols

`export_plugin!` exports every symbol; a host refuses a library that lacks one
of the tables.

| Symbol | Table | Purpose |
|---|---|---|
| `drasi_plugin_metadata` | `Metadata` | The plugin's metadata (JSON); on a failed definition, a failure status that the Host reports as "plugin definition failed: ..." |
| `drasi_plugin_entry` | `PluginHandle` | The factory tables |
| `drasi_plugin_logging` | `HostLogger` → `PluginLogger` | Installs the host's log forwarder; `set_max_level` changes the level later |
| `drasi_plugin_configuration` | `ConfigurationMetadata` | Configuration schemas |
| `drasi_plugin_info` | `PluginInfo` | Presentation (name, description, icon) and build provenance |
| `drasi_plugin_telemetry` | `PluginTelemetry` | Operation context, completed spans and logs, scoped metrics, query observations |
| `drasi_plugin_batching` | `PluginBatching` | Batched reaction handling (`HANDLE_BATCH`) |
| `drasi_plugin_recovery` | `PluginRecovery` | Source progress and retention for factories declaring `source_progress` |
| `drasi_plugin_position_policy` | `PluginPositionPolicy` | Position policy |
| `drasi_plugin_activation_credentials` | `PluginActivationCredentials` | Credentials resolved for each activation |
| `drasi_plugin_source_schema` | `PluginSourceSchema` | Reads of a source's data schema |
| `drasi_plugin_output_reads` | `PluginOutputReads` | Output snapshot, committed head and replay reads |
| `drasi_plugin_output_follow` | `PluginOutputFollow` | Leased follow of an output |
| `drasi_plugin_management` | `PluginManagement` | Live update assessment and apply |
| `drasi_plugin_bootstrap_coordination` | `PluginBootstrapCoordination` | A source's coordination of paired bootstrap providers |
| `drasi_plugin_bootstrap` | `PluginBootstrap` | Bootstrap factories and snapshot streaming |
| `drasi_plugin_providers` | `PluginProviders` | Secret-store and identity provider factories |
| `drasi_plugin_delivery_reaction` | `PluginDeliveryReaction` | Delivery reactions whose deliveries the Host runs |
| `drasi_plugin_owned_state` | `PluginOwnedState` | Inventory and erasure of external state for orphan pruning |

The list of tables is the `extensions!` macro in `drasi-plugin-abi`; the SDK
generates its exports and the Host its symbol checks from it.

## Payloads and limits

| Payload | Format |
|---|---|
| Metadata, configuration, declarations, assessments | JSON |
| Envelopes and operation payloads | Named-field MessagePack with bulk binary buffers (wire version 1) |
| Lifecycle requests | MessagePack `LifecycleRequest` |

| Limit | Value |
|---|---|
| Metadata, manifest, description or assessment (`MAX_METADATA_BYTES`) | 1 MiB |
| One message crossing the ABI (`MAX_MESSAGE_BYTES`) | 64 MiB |

No Rust layout, allocator, future, trait object, `Arc`, `Bytes` or task-local
crosses the ABI. Borrowed bytes last for one call; owned buffers and handles
are released once, by their producer, from any thread. Asynchronous work is an
operation handle the host polls; a poll never waits for I/O, and cancellation
is not rollback. Every entry point contains panics. Host and plugins share the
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
[factory kind](../identifiers.md#factory-kinds)), configuration schema, ports,
`Capabilities` and its kind's four capability lists. Three calls cross the
`FactoryVtable`:

| Call | Purity | Returns |
|---|---|---|
| `declare(DeclareRequest)` | Pure, no I/O, secrets as placeholders | `InstanceDeclaration` (claims, relational facts, state and runtime fingerprints) or a `ConfigurationRefusal` naming the setting |
| `create(request, control, ServiceBindings)` | Configuration only; activation and I/O belong to lifecycle operations | The component |
| `assess` (management table) | Pure, while the object may run | An `Assessment`: unsupported, or the boundary (`pause`, `stop`, `replace`) |

The claims and when they are checked are in [capabilities](capabilities.md).

Kinds use `<publisher>.<role>/<name>` and must name the factory's role.
`Capabilities::continuous_query` marks a Continuous Query; only a continuous
model may set it. It becomes the descriptor's `continuous_query` flag, not
another role or kind value.

## Host services

A factory declares each service it needs once, in `Capabilities::services`
(`HostServices`). The Host binds them together and passes them to
`Factory::create` in `ServiceBindings`; `PluginDefinition::new` refuses a
contradictory declaration or a declared factory-level capability without its
implementation.

| `HostServices` field | `ServiceBindings` / handler | Provides | Roles |
|---|---|---|---|
| `source_admission` | `admission: HostAdmission` | Bounded publication through the source's outgoing journal, with producer sessions and receipts | Single-output source |
| `source_progress` | `source_progress: HostSourceProgress` | The saved positions of the source's subscribers, read-only, with subscriptions | Source |
| `output_snapshot_reads` | `output_snapshots: HostOutputSnapshots` | Committed snapshots of other components' outputs | Reaction, continuous model |
| `component_state` | `state: ComponentStateService` | Durable component-scoped key-value state, committed atomically, erased with the component | Source, reaction |
| `credentials` | `credentials: CredentialService` | On-demand credentials from the bound identity resource during an activation | Any |
| `activation_credentials` | `ActivationCredentialContext` | Credentials resolved for each activation and erasing dispose | Any |
| `bootstrap_coordination` | `PluginSourceBootstrapCoordinator` | One source-owned initialization of paired bootstrap providers and catch-up of returning subscribers | Source |
| `delivery_reaction` (`External` or `Transactional`) | `PluginDeliveryReaction` / `PluginTransactionalDeliveryReaction` | The Host's `DeliveryRunner`: one operation at a time, retries and delivery progress | Reaction |
| `reaction_batching` | `HANDLE_BATCH` | Input batches the Host collects | Reaction |
| `Capabilities::indexed_processing` | `processing: HostProcessing` | Host-owned indexed processing and scheduling | Continuous model |

`source_progress`, `source_admission` and `output_snapshot_reads` may be left
unbound by a graph; `delivery_reaction` and indexed processing are required
whenever declared. Each service is described in the
[plugin SDK guide](../../components/plugin-sdk/README.md#host-services).

The Host adds the storage-service requirements for the slots it serves:
`indexedState` for `processing`, `keyValueState` for `state`,
`source_progress`, `input_progress` and `delivery`. These augment the kind's
lists and each declaration with a bound slot. Delivery additionally requires
`persistence`. Admission binds a journal; DrasiLib checks that journal's store
instead. See the [complete M1.h mapping](capabilities.md#state-store-services-and-slot-requirements).

## SDK traits by role

A plugin crate depends on `drasi-plugin-sdk` alone; `drasi_plugin_sdk::prelude`
imports the common set, `drasi_plugin_sdk::contracts` the shared messages and
codecs, and `drasi_plugin_sdk::types` the graph values.

| Role | Factory | Component traits | Optional handlers |
|---|---|---|---|
| Source | `Factory` | `PluginComponent` + `PluginSource` | `PluginDurableOutput`, `SourceRereadCheck`, `PluginManagement` |
| Continuous model | `Factory` | `PluginComponent` + `PluginContinuousModel` | `PluginInputBindings`, `PluginBootstrapInput` / `PluginDurableBootstrapInput`, `PluginDurableOutput`, `TransactionalComponent`, `PluginManagement` |
| Reaction | `Factory` | `PluginComponent` + `PluginReaction` | `PluginDeliveryReaction` / `PluginTransactionalDeliveryReaction`, `PluginInputBindings`, `PluginBootstrapInput`, `PluginManagement` |
| Service | `Factory` | `PluginComponent` + `PluginService` | `PluginManagement` |
| Bootstrap provider | `BootstrapFactory` (pure `describe`), `PairedBootstrapFactory` | `QuiescentBootstrapProvider` or `DurableBootstrapProvider` | — |
| Secret store | `SecretStoreFactory` | `SecretStore` | — |
| Identity provider | `IdentityProviderFactory` | `IdentityProvider` | — |
| State store | `StateStoreFactory` (SDK feature `state-stores`) | `StateStore`; static only, refused by a shared-library export | — |

`PluginComponent` holds the six lifecycle hooks (`initialize`, `start`,
`pause`, `resume`, `stop`, `dispose`, all required) and the component's
configuration. A capability's handler exists exactly when the factory declares
the capability. Provider factories are published with
`PluginDefinition::with_providers` and described by `ProviderFactoryMetadata`
(`ResourceRole` `secretStore`, `identityProvider` or `stateStore`). These
deliberate `Provider*` API names and the `providers` extension remain.
The standards
list what each role must meet: [sources](../../components/sources/STANDARD.md),
[bootstrap providers](../../components/bootstrap-providers/STANDARD.md),
[continuous models](../../components/continuous-models/STANDARD.md) and
[reactions](../../components/reactions/STANDARD.md).

## Service and provider limits

The bounds the host services and providers enforce. A request beyond a limit
is refused.

| Service | Limit |
|---|---|
| Component state (`component_state`, `ComponentState`) | Keys 256 bytes; values 1 MiB; 1,024 entries and 16 MiB per component; 1,024 mutations per commit (`drasi_contracts` `MAX_STATE_*`) |
| Scheduled processing (`HostProcessingContext`) | Keys 256 bytes; payloads 64 KiB; 4,096 outstanding requests; 1 MiB of encoded scheduling state (`MAX_SCHEDULED_*`) |
| Bootstrap initialization state (`BootstrapState`) | 1 through 65,536 bytes (`MAX_BOOTSTRAP_STATE_BYTES`) |
| Source transactions | Transaction IDs 1 through 256 bytes; opaque source positions 1 through 65,536 bytes, including framing and identity (`MAX_SOURCE_POSITION_BYTES`) |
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
| Directory scan | `PluginLoader` with `PluginLoaderConfig { plugin_dir, file_patterns }` |
| Default file patterns | `libdrasi_*`, `drasi_*` (`DEFAULT_PLUGIN_FILE_PATTERNS`) |
| Library extensions loaded | `.dylib`, `.so`, `.dll`; `.rlib`, `.rmeta` and `.d` beside them are ignored |
| Two shared libraries with one base name | Refused as ambiguous |
| One file | `drasi_host_sdk::loader::load_plugin_from_path` |
| Filename to repository reference | `plugin_reference_from_filename`: the complete package suffix becomes `plugin/<metadata.name>`, never a component kind |
| Local registry search and resolution | `LocalDirRegistry` uses those repository references; `plugin/source-*` does not match the multi-role `plugin/mock` library |
| Registration | `PluginRegistry::register_plugin`, then `factory_registry()` and `query_factory()` for the DrasiLib builder |
| Plugin I/O runtime workers | `DRASI_PLUGIN_WORKERS_<PLUGIN_ID>` (the plugin ID in upper case, every character other than an ASCII letter or digit replaced by `_`), else `DRASI_PLUGIN_WORKERS`, else `PluginDefinition::with_io_workers`, else 1. An environment value outside 1 to 64 is ignored with a warning |

Verifying signatures and resolving published plugins from an OCI registry are
separate steps (Host SDK features `registry` and `fetcher`); see the
[Host SDK guide](../../components/host-sdk/README.md#oci-registry-and-signature-verification).
