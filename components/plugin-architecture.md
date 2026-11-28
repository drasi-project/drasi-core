# Drasi Plugin Architecture

**Current development architecture.**

> **Status:** the ordinary Source/Reaction plugin family (`drasi-plugin-sdk`,
> `drasi-ffi-primitives`, ABI 0.19) has been removed. The host loads only the
> native computation family; any other library fails as an unsupported plugin
> ABI. The legacy crates are kept for reference in `components/legacy/` and are
> not built. Sections below that describe the ordinary family, its vtables,
> callbacks and loader are historical and will be rewritten.

This guide explains which interfaces a component implements, what the host owns,
and how separately built libraries are loaded. Use matching Core and Server
sources when developing this branch; an arbitrary released plugin is not
automatically compatible with a modified local SDK.

## Overview

Drasi has **one execution engine, ComputationGraph**, and two plugin families:

| Family | Purpose | Authoring interface |
|---|---|---|
| Native computation | Sources, transformers, sinks and services with explicit ports and envelopes; optional bootstrap and handled-consumer services | `drasi-computation-plugin-sdk` |
| Ordinary Source/Reaction compatibility | Existing source, reaction, bootstrap, identity-provider and secret-store integrations | `drasi-plugin-sdk` and the corresponding public `drasi-lib` traits |

Both families execute through the instance graph. The older APIs are adapters,
not a second engine. New native components should use the native SDK rather than
importing the ordinary Source/Reaction implementation.

**Static linking and dynamic loading are packaging choices, not Server build
modes.** The current Server has no `builtin-plugins` or `dynamic-plugins` feature
switch. It loads selected libraries through the Host SDK and retains a small
set of statically registered application/bootstrap helpers. Embedding
applications may register statically linked implementations explicitly.

The singular `dynamic-plugin` feature belongs to each plugin crate and enables
its export entry points. It does not switch the graph runtime.

### Coexistence and migration decision

Making ComputationGraph the runtime does not require converting every plugin.
Required ordinary plugins remain supported through graph-owned adapters until
their callers move. Native libraries are selected explicitly, not substituted
automatically for an ordinary plugin with a similar name.

The dependency rule is directional: native libraries cannot depend on the
ordinary SDK or graph runtime. Only the query transformer may depend on the
query evaluator and parser. An ordinary Rust compatibility entry point may
delegate to a native implementation instead of copying it; that does not give
the native library a dependency on the old host. Protocol, mapping and SQL logic
shared by both families belongs in the relevant `*-common` crate.

Convert remaining families in separately qualified changes, then remove an
ordinary entry point only after its required callers and behavior are covered.
The already removed application-bootstrap descriptor is an explicit breaking
change; the provider is now DrasiLib's built-in
[application bootstrap provider](../lib/docs/application-components.md#application-bootstrap-provider).
Package versions follow workspace release tooling; native ABI metadata and
configuration versions are independently checked and are not inferred from
the package version.

**Ordinary queries require an explicitly registered factory.** The native query
plugin runs the existing Core evaluator inside a normal Transformer. The Host
SDK's ordinary-query adapter supplies the actual selected index provider,
progress owner, bootstrap provider, result catalogue and scheduling resource.
There is no private graph, fallback evaluator or implicit query-plugin
dependency in `drasi-lib`. The linked `ContinuousQueryTransformer` remains an
explicit reference implementation, not an automatically selected default.

The indexed plugin supports normal memory, persistent atomic and explicitly
non-atomic providers, including bootstrap, archives, joins, middleware, scheduled work,
test clocks, replacement and removal. Query configuration and canonical
result/recovery behavior are shared through `drasi-query-common`. Ordinary
read APIs, indefinite subscriptions and reactions use the existing graph-owned
result outlet. Large snapshots/history and snapshot/live attachment transfer
one immutable observation in bounded pages; the Host keeps no result mirror.
Query output metrics use canonical metadata, and recovery consumers can read
positively retained state after completed cleanup without enabling ordinary
inactive reads or recreating an evaluator.
Server registers the unique eligible loaded query factory before ordinary
query creation. Non-atomic publication reuses the existing pending-output/reset
protocol and never claims atomicity for independent writers. Remaining
payload, native-coverage, full-suite, performance and reference-retirement work
is tracked in [CW-76 through CW-80](../lib/docs/computation-graph-remaining-work.md#cw-76).

## Architecture Diagram

```mermaid
flowchart TD
    Application["Server or embedding application"]
    Registry["Host SDK: verify, discover and load plugin families"]
    Graph["DrasiLib: one ComputationGraph"]
    Native["Native component library"]
    Ordinary["Existing Source/Reaction-family library"]
    Adapters["Graph-owned ordinary adapters"]
    Query["Explicitly registered native query transformer"]
    Engine["Existing Core query evaluator"]
    Providers["Host-supplied storage and resource owners"]

    Application --> Registry
    Application --> Graph
    Registry --> Native
    Registry --> Query
    Registry --> Ordinary
    Graph -->|"Host proxy, bounded native operations"| Native
    Graph --> Adapters
    Adapters --> Ordinary
    Graph -->|"Same native transformer contract"| Query
    Query --> Engine
    Graph --> Providers
```

Native graph processing stays in graph-owned tasks. A plugin's auxiliary I/O
runtime does not become another graph scheduler.

## Crate Responsibilities

Paths below are relative to the Core repository unless noted otherwise.

| Package | Location | Responsibility |
|---|---|---|
| `drasi-core-types` | `core-types/` | Shared values and provider descriptions, without an evaluator |
| `drasi-computation-contracts` | `components/computation-contracts/` | Native messages, identities, schemas, codecs and worker primitives |
| `drasi-computation-plugin-abi` | `components/computation-plugin-abi/` | Versioned C-compatible native tables and extension entry points |
| `drasi-computation-plugin-sdk` | `components/computation-plugin-sdk/` | Plugin-side native traits, factories, exports and operation handling |
| `drasi-host-sdk` | `components/host-sdk/` | Loading both families and adapting their operations to host-owned services |
| `drasi-plugin-sdk` | `components/plugin-sdk/` | Existing Source/Reaction-family descriptors, exports and callbacks |
| `drasi-ffi-primitives` | `components/ffi-primitives/` | Dependency-free C-compatible types and declarative macros |
| `drasi-lib` | `lib/` | Graph ownership, query assembly, lifecycle, ordinary APIs and injected storage |
| `drasi-core` | `core/` | Shared query algorithms and transaction/index machinery |
| `drasi-query-common` | `components/query-common/` | Existing query configuration, builder and canonical result/read implementation shared by linked and loaded query adapters |
| `drasi-server` | Sibling `drasi-server/` repository | Configuration, verified plugin installation, APIs, UI and process lifecycle |

Native plugin data/interfaces must not pull in `drasi-lib`, the evaluator,
parsers or the ordinary plugin SDK. Use
[`make check-native-dependencies`](../Makefile) to protect that separation.
The query plugin is the explicit evaluator-dependent exception; it does not
weaken dependency checks for the SDK or non-query components.

## Plugin Types

### Native components

A native library can expose factories for `NativeSource`, `NativeTransformer`,
`NativeSink` and `NativeService`. Each also implements `NativeComponent`.
The factory describes its configuration, ports, schemas, completion behavior
and actually implemented capabilities. Snapshot replacement is declared per sink
input port and must match the handlers the constructed sink actually registers.
Construction is configuration-only;
activation and I/O belong to lifecycle operations.

Sinks and transformers may separately opt into input-binding updates. The graph
then supplies actual incoming producer endpoints and streams before startup and
at processing boundaries, including after rebinding. This is distinct from
construction-time bindings, which can require reconstructing a component. See
the native SDK guide for repetition, cancellation and transaction-step limits.

Native bootstrap providers are negotiated through the bootstrap extension,
not another graph processing role. Handled-consumer factories use the consumer
extension. An interface being available in the SDK does not prove that every
connector supports it.

Start with the [native SDK guide](computation-plugin-sdk/README.md), the
[independent component layout](computation-plugins/README.md), and the
[network contract and limits](computation-plugins/NETWORK.md).

### Source Plugins

The existing ordinary family implements `drasi_lib::sources::Source` and
`drasi_plugin_sdk::SourcePluginDescriptor`. Sources publish ordinary source
events through graph-owned adapters. See the [source authoring guide](sources/README.md).

### Reaction Plugins

The existing family implements `drasi_lib::reactions::Reaction` and
`drasi_plugin_sdk::ReactionPluginDescriptor`. A reaction's successful call does
not establish durable or exactly-once destination completion unless that
implementation supplies the required contract. See the
[reaction authoring guide](reactions/README.md).

### Bootstrap Plugins

Ordinary providers implement `drasi_lib::bootstrap::BootstrapProvider` and
`drasi_plugin_sdk::BootstrapPluginDescriptor`. They retain their own typed
configuration and receive the documented execution context/settings. Native
providers instead use `NativeBootstrapProvider` from the native SDK. See the
[ordinary bootstrap guide](bootstrappers/README.md).

### Identity, secret and storage providers

Native plugins publish **provider factories** next to component factories:
secret stores and identity providers (loaded statically or dynamically through
the `drasi_computation_plugin_providers_v1` extension: factory list, pure
`validate`, configuration-only `create`, and a provider handle with polled
OPEN, concurrent REQUEST and CLOSE operations) and index providers (static
only, linked in process through the same plugin definition). The Host turns a
provider into a resource of role `SecretStore`, `Identity` or `IndexBackend`,
named by kind in `secretStore`, `identity` and `indexes` recipes. Request and
reply payloads are bounded named MessagePack defined per category
(`computation-plugin-abi/src/{secret_store,identity}.rs`). The ordinary
descriptor family still loads its own identity-provider and secret-store
plugins until it is removed. State stores and WAL implementations are supplied
by the host and statically linked.

## How Dynamic Plugin Loading Works

### Loading Sequence

1. The application selects its plugin directory and dependencies. Server may
   install declared dependencies when `autoInstallPlugins` is enabled; loading
   does not itself authorize an unrequested download.
2. Server applies its verification policy before opening a library. Metadata
   discovery executes native code, so a metadata-only read is not a sandbox.
   Local directory discovery cannot be represented as verified OCI installation.
3. The Host SDK identifies the family and validates target, metadata, versions
   and capability tables. A malformed native declaration is an error; it must
   not silently fall back to ordinary registration.
4. The loader registers verified factory proxies and their configuration
   descriptions. Factories construct components when the graph needs them.
5. The instance graph owns activation, processing, observations and cleanup.
   Library handles stay pinned for process lifetime; removing a graph component
   does not unload its executable code.

See [family discovery](host-sdk/src/loader.rs),
[native loading](host-sdk/src/computation/loader.rs) and
[registry assembly](host-sdk/src/plugin_registry.rs).

### Plugin Entry Points

The entry points are family-specific; a plugin does not always export exactly
the same two symbols.

| Family | Base metadata / entry point | Additional interfaces |
|---|---|---|
| Native | `drasi_computation_plugin_metadata` / `drasi_computation_plugin_entry` | Separately negotiated configuration, plugin information (`info_v1`: presentation and build provenance), admission, recovery, bootstrap, consumer, batching, query-snapshot, output-read, output-follow and execution-context telemetry extensions |
| Ordinary compatibility | `drasi_plugin_metadata` / `drasi_plugin_init` | The selected ordinary SDK's registration and callback interfaces |

Use the corresponding SDK export macro rather than writing these interfaces by
hand. Unknown versions or a malformed advertised extension must fail explicitly.

The optional `drasi_computation_plugin_info_v1` extension carries the plugin's
and its factories' display name, description and icon, and its build provenance
(SDK and core versions, git commit, build time). Metadata-only scans read it
without calling the entry; listings (`PluginKindEntry`,
`PluginRegistry::computation_kinds`) include component, bootstrap and provider
kinds with their presentation.

The telemetry family evolves through separate V1, V2 and optional V3 exports.
V3 adds transient handled-branch ownership transport; it does not append fields
to frozen base/V1/V2 tables or change persisted/event payloads. Host-owned
monotonic clocks and Rust ownership objects do not cross FFI. Native input/reply
leases and callback contexts have separate retain/release obligations.

### Version Validation

Package versions, component configuration versions and binary interface versions
serve different purposes. Do not substitute one for another.

| Host interface | Accepted plugin interface |
|---|---|
| Native computation ABI 0.1.0 | Same major and minor (0.1) while pre-1.0, matching target and wire version 1; any other version is rejected before any callback; advertised capabilities/extensions are validated separately |
| Ordinary ABI 0.19.x | Ordinary 0.19.x on the same target; mandatory binding and fallible lifecycle tables |
| Ordinary 0.16.x to 0.18.x component layouts | Reject before plugin initialization; rebuild with the current ordinary SDK |
| Missing metadata, wrong target, incompatible or unknown interface | Reject; never guess a compatible layout |

Native base tables and strict metadata are checked independently of the wire version 1
MessagePack payload definition. ABI 0.1 carries the native lifecycle contract
(INITIALIZE, START, PAUSE, RESUME, STOP, DISPOSE) and the optional management
extension for assess/apply; an advertised capability must match the implemented
tables rather than follow from SDK presence.

The ordinary ABI (since 0.18) separates required runtime-context binding from optional
once-per-object initialization, adds disposal and temporary processing-pause
hooks, and names destructive cleanup `delete_owned_resources`. Initialization
and disposal return failures through the vtable instead of reporting success
before cleanup completes.

The state-store layout and transferred ownership introduced in 0.17 are
unchanged. Listing reports failure rather than an empty result, and a versioned
durability callback follows the older table prefix.
It describes the actual provider; unavailable evidence cannot satisfy a stronger
recovery assertion. The proxy releases its transferred service ownership.
Preserving that layout does not make old Source/Reaction component tables loadable.
Bootstrap settings/properties are bounded and forwarded, and explicit source
replay from sequence zero is preserved. None of these facts alone establishes
atomic snapshot/live handover or exactly-once external effects.

## FFI Boundary Design

Here **FFI** means the checked C-compatible interface between independently
built libraries. Rust memory layouts are not part of that contract.

### Serialized Payload Pattern

Native metadata/configuration are JSON. Native wire version 1 carries typed
envelopes and bulk byte buffers as named MessagePack records. The persisted
envelope representation is a separate contract; changing transport encoding
does not authorize rewriting saved state.

Ordinary event payloads also cross as serialized bytes in C-compatible
envelopes. Configuration and bootstrap settings have their own documented
JSON formats and limits. A pointer to a `SourceChange`, trait object or
`bytes::Bytes` from another build is not a valid payload representation.

Use the shared codecs and preserve type, identity, before/after image and
source-progress information. Do not silently truncate, drop decode failures,
or reinterpret a damaged snapshot as empty.
The old cross-library Rust-layout failure is documented in
[issue #602](https://github.com/drasi-project/drasi-core/issues/602) and
[the ordinary payload implementation](plugin-sdk/src/ffi/payload.rs).

### Vtable Pattern

Native tables carry validated headers; ordinary tables use checked metadata
to select a known layout. Both carry function pointers, and opaque state remains
owned by its producer. The native SDK turns asynchronous work into an operation
handle with cooperative polling, wake, cancel and release operations. The Host
proxy adapts these operations to graph traits.

No Rust `Future`, `Arc`, trait object, storage owner or task-local representation
crosses the native interface. Copy one-call borrowed input before deferred work;
release transferred output through its producer even on decode failure.

### Cross-cdylib Ownership Contract (Shared System Allocator)

Native buffers and handles are retained/released by producer-side callbacks.
The Host's `ReceivedBytes` borrows the producer's immutable result allocation
and releases it exactly once. It does not free foreign Rust containers.

Some **ordinary compatibility** interfaces transfer fixed C-compatible tables
or envelopes using the shared System allocator. Preserve that family's specific
allocation/free rules. The workspace therefore forbids custom global allocators;
[cargo-deny](../deny.toml) guards known allocator dependencies.
A shared allocator never makes arbitrary Rust layouts or foreign `Bytes`
objects safe to exchange. See
[issue #378](https://github.com/drasi-project/drasi-core/issues/378).

### Reverse Vtables (Host → Plugin)

The Host can lend narrowly scoped services to a plugin, not the complete graph
or arbitrary storage owners. Current native extension contracts include:

| Service | What it provides | What it does not promise |
|---|---|---|
| Admission | Bounded publication through the actual outgoing journal, stable identity and uncertain outcomes | Arbitrary storage access or destination completion |
| Read-only source progress | Committed positions and cancellation-safe subscriptions | Permission for the plugin to advance another owner's progress |
| Bootstrap | Query-owned providers, bounded snapshot polling and borrowed initialization-state requests | A second bootstrap executor or partial snapshots treated as complete |
| Source/bootstrap coordination | One actual source-owned initialization engine and query-scoped bootstrap handles, with graph-owned resource lifetime | Application SQL access, a path-global registry or a separate copied database worker |
| Source data schema | Bounded reads of the active source's actual catalog, independent of pending data processing | SQL reads/writes or substitution of factory configuration metadata |
| Output snapshot/replay/follow | Per-output providers over the component's own state, bounded typed answers and leases that end on stop, restart and release | A shared row store, streaming of unbounded data, crash-durable handover or a generic live-follow coordinator |
| Handled consumers | Existing delivery runner, retries and completion state; borrowed transactional state when selected | An independent plugin commit or atomic remote effects |
| Telemetry context V1 | Bounded portable operation/input/output context, receiver scope restoration and context-bearing admission/consumer calls | Completed-span/log collection, exporters or native metric callbacks |
| Shared telemetry V2 | Scoped constructor/worker bindings, completed spans/logs, direct metric registration/updates and host root sampling | Plugin-owned exporters, sampled metrics, Rust layouts across FFI, or changes to V1/base tables |
| On-demand credentials (`ServiceBindingsV1::credentials`, `HostCredentialsV1`) | Bounded credential requests to the bound identity resource during an activation or erasing dispose, with the resource's fixed context applied | Provider objects, cached credentials, or requests outside the activation window |

The current transactional participant has no commit operation. The actual
transaction owner controls commit/rollback. Managed consumer/bootstrap retirement
holds the verified existing owner through a configuration decision; successful
stop alone is not proof that all pending output was handled.
Explicit loss authorization does not delete processing data or bypass failed
cleanup. Detailed service contracts live in the [native SDK guide](computation-plugin-sdk/README.md).

## Runtime Model

### Multiple Tokio Runtimes

The native SDK owns one process-lifetime I/O runtime per plugin definition, in a
loaded binary and when plugins are linked statically, entered while the host
polls that plugin's futures so timers/sockets have their own drivers. Its worker
count defaults to one and is set by `PluginDefinition::with_io_workers`, which
`DRASI_PLUGIN_WORKERS_<PLUGIN>` and then `DRASI_PLUGIN_WORKERS` override.
It does not spawn a separate graph or processing scheduler.
The host controls when each component operation runs.

The ordinary family uses its own runtime and existing synchronous callback
bridges. Different compatible builds need not share Tokio's Rust layout.
Neither model permits host task-locals or runtime-owned Rust objects to cross
the boundary.

There is no universal "negligible" cost per plugin call. Serialization,
allocation, scheduling, work granularity and data locality all matter. Measure
the actual path; the optional-query experiment is not a production performance
guarantee.

### Async → Sync Bridge

An `extern "C"` entry point is synchronous, but a **native** call can return an
operation handle whose future is then polled asynchronously. It need not start
an OS thread and block until all work finishes.

The **ordinary compatibility** lifecycle callbacks remain synchronous C calls,
but their Host proxies submit them to per-instance retained blocking workers.
Waiting does not block a `current_thread` executor. Cancellation/timeouts retain
the worker, actual component and library; retry joins the original call before
conflicting lifecycle work can proceed. A synchronous callback cannot be
force-cancelled safely. This is not the native operation-handle model, and async
Rust syntax alone is not evidence that unfinished effects have stopped.

## Lifecycle observations

The graph owns an object's initialization, repeatable activation cycles and final
disposal. For native components, destructive removal is a dispose whose context
carries `StateIntent::Erase`:

```text
construct → mandatory framework binding → initialize
              start → [pause → resume] → stop → start → stop
              dispose(reason, Preserve | Erase) → final release
```

For ordinary Source/Reaction implementations, required
`bind_runtime_context(SourceRuntimeContext/ReactionRuntimeContext)` is async and
returns `()`. It wires base services independently of optional developer hooks.
`initialize`, `start`, `stop`, `dispose`, `pause_processing`, and
`resume_processing` are no-argument async `Result<()>` hooks with no-op defaults.
Native authors use `NativeComponent` and the role interfaces from the
[native SDK](computation-plugin-sdk/README.md), not ordinary bases or vtables.
Its six hooks (`initialize`, `start`, `pause`, `resume`, `stop`, `dispose`) are
required and take typed contexts carrying the operation ID, cooperative deadline
and cancellation token; passive components opt in with `passive_lifecycle!`.
A native pause that cannot be honoured returns `unsupported`, never a no-op.

Initialize once per **actual constructed object**, not per UUID, port,
subscription, wrapper or loaded library. A stopped object remains initialized;
same-instance restart does not reconstruct, initialize or dispose it. A new
object with the same logical UUID has its own lifecycle. Borrowed objects remain
the actual owner's responsibility.

Failed initialization prevents start and still requires disposal of the partial
object; a new initialization attempt needs a new object. Failed start may require
stop to settle acquired work. Initialized-but-never-started objects also receive
dispose. Failed, timed-out or cancelled cleanup retains the owner and unfinished
work for retry and blocks conflicting restart/replacement. A successful disposal
transition occurs once; interrupted cleanup must be retry-safe.

Normal stop settles activation work according to the actual delivery contract,
not inferred guarantees about external effects. Dispose releases remaining
instance-lifetime resources; neither operation deletes persistent data.
Native committed-progress readers become not ready during graceful cleanup,
without reporting a processing failure. Plugin-bound views are revoked;
failed, cancelled or abandoned cleanup still fences the owner until confirmed
resource cleanup permits recovery. Closed durable consumers retain their last
confirmed cursors for upstream cleanup, but processing must recover before
readiness returns.
Native destructive removal runs stop, then dispose with
`DisposeReason::Removal` and `StateIntent::Erase`, only for components declaring
`erases_owned_state`. Dispose erases owned state first; erasure must be
idempotent because a failed dispose is retried with the same reason and intent.
Shutdown and initialization-failure disposal always preserve state. Deletion
failure does not become successful removal. Ordinary Source/Reaction
`delete_owned_resources` defaults to unsupported and runs only on explicit
destructive removal, after successful stop and before dispose. Temporary pause
(native `pause`/`resume`, ordinary `pause_processing`/`resume_processing`)
retains activation and is not an alias or mandatory prelude to stop/start.

Native updates are separate from the lifecycle: the factory's pure `assess`, or
an instance's optional `NativeManagement::assess`, returns an `Assessment` with an
`UpdateBoundary` (Pause, Stop or Replace, stored as InPlace, Restart or
Recreate). The host establishes that boundary, then calls `apply` for Pause or
Stop; Replace disposes the old object and constructs a new one. `Refused` and
`Failed` leave the object unchanged; `Damaged` leaves it failed (stopped with
Abort and disposed) without automatic replacement; an interrupted apply is never
retried on the same object.

Ordinary ABI **0.19 is creation-only for managed updates**: its descriptor/FFI
tables do not export factory planning or `apply_update`. A loaded plugin or
creation descriptor does not authorize same-UUID replacement, state loss,
drainage, or pause-dependent updates. Managed updates require explicit
author-provided planning and implemented capabilities, not opaque replacement
callbacks. No-op lifecycle hooks are not capability evidence.

Native SDK operations retain panic-damage state, reject further normal work on
a damaged component, and allow cleanup. The Host preserves typed failure causes.
The ordinary ABI 0.19 bridge returns supported source/reaction initialization
panics as failures and prevents reuse of that damaged instance while allowing
disposal. Old component layouts are rejected, not upgraded. Neither family can contain `panic=abort`,
unsafe-memory corruption or arbitrary non-yielding code within the process.

Graph-supplied `ComponentUpdateSender` coalesces readiness, the first unobserved
failure and the latest status in a bounded mailbox. It is not an event history.
An ordinary MPSC sender converted to that wrapper retains queue semantics.
Revoking an observer prevents reuse; it does not join a plugin's background
tasks.

Use the shared owned-worker helpers: register before spawning, retain handles
through cancelled waits/timeouts, and await cleanup before replacement. The
helpers do not discover arbitrary private threads. An abort request or a dropped
future is not proof that all effects stopped. See
[worker primitives](computation-contracts/src/workers.rs) and
[the runtime ownership guide](../lib/AGENTS.md).

## Logging and Tracing

Report the component's actual native role and instance identity. Native control
and Host observation paths retain graph ownership; ordinary wrappers use their
existing log and lifecycle callbacks. No plugin should silently replace the
embedding application's global logging configuration.

### Plugin → Host Log Bridge

The ordinary `export_plugin!` setup installs its `FfiLogger` bridge and forwards
supported log records through the host callback. `tracing` to `log` fallback
depends on the configured subscriber/features; it is not a replacement for a
documented native tracing contract. Consult
[logging and worker guidance](../lib/docs/developer-guide/README.md#observing-the-application)
and the SDK's actual supported interfaces before adding instrumentation.

`export_computation_plugin!` exports the native logging extension
(`abi::logging`): right after loading, the Host hands the library a forwarding
callback with its current level, and the library returns a table whose
`set_max_level` changes that level after load.
`drasi_host_sdk::computation::set_max_log_level` applies a new level to the
Host's `log` facade and to every loaded library; statically linked plugins share
the Host's facade.

## Plugin Development Guide

### Creating a native plugin

Use a normal component package with explicit native metadata:

```toml
[lib]
crate-type = ["lib", "cdylib"]

[features]
dynamic-plugin = []

[package.metadata.drasi-plugin]
abi-family = "computation"
abi-version = "0.1.0"
kind = "example-native"
```

Implement `NativeComponent` plus the processing trait, then a configuration-only
`Factory`. Register executable schemas and factories in `PluginDefinition`.
Gate `export_computation_plugin!` behind `dynamic-plugin`. Include the actual
configuration persistence hook, not a placeholder success response.
The [counter](computation-plugins/sources/counter/src/lib.rs) and
[SSE sink](computation-plugins/sinks/sse/src/lib.rs) are concrete examples.

### Creating a New Source Plugin

For an **existing ordinary integration**, use the Source trait, descriptor and
`export_plugin!` conventions in the [source guide](sources/README.md). Gate its
export behind `dynamic-plugin`; keep source/bootstrap element identities
consistent. Do not use this older recipe as the starting point for a new native
source.

### Creating a Reaction Plugin

For an **existing ordinary integration**, use the Reaction trait, descriptor
and [reaction guide](reactions/README.md). Persist all required settings and keep
real queue/worker ownership. Native sinks and handled consumers use the native
SDK instead; merely renaming a reaction does not supply the new contracts.

## OpenAPI Schema Flow

Native factory metadata supplies a typed field schema, including the members of
object fields, the items of arrays and maps, and conditional requirements. The
optional `configuration-v1` extension adds descriptions, defaults, limits,
allowed values and `x-ui:*` form hints at every level. The shared Host schema is
used by Server's kind-schema, plugin metadata and OpenAPI surfaces. Constructors
still validate relationships between fields and actual resources.

Ordinary descriptors provide their configuration schema through the existing
JSON schema callbacks. Server merges these into its API schema separately from
native discovery. Do not advertise unsupported choices without their actual
restriction: for example, native gRPC currently permits only `batchSize=1`.
See [configuration descriptions](computation-plugin-sdk/README.md#configuration-descriptions).

## Build System

Run the following commands from **Core**:

```sh
cargo run -p xtask -- list-plugins
make check-native-dependencies
make build-native-standard-plugins
make build-native-network-plugins
```

`make build-native-plugins` combines the dependency check and those native build
targets. For generic discovery/build/staging, use `cargo run -p xtask --
build-plugins` (also available as `make build-plugins`). The generic builder stages
artifacts under the selected target/profile's `plugins` directory; the focused
native Cargo targets leave libraries in the target/profile directory.

### Static Build (default)

This heading is retained for old links, not as a Server mode. An embedding
application links component crates and registers their implementations
explicitly. A normal `cargo build` of Server does **not** link every connector.
Server's statically registered core helpers are the no-op/application bootstrap
providers and application reaction; native bridge/child-host factories are
registered in its native assembly path.

### Dynamic Build

Build one existing native plugin independently:

```sh
cargo build --lib -p drasi-computation-sink-sse \
  --features drasi-computation-sink-sse/dynamic-plugin
```

For a matching Server checkout, run from **Server**:

```sh
make prepare-build
cargo build
make build-local-plugins-debug
```

The Server's plugin-origin checks select matching local SDK builds on this
development branch. Rebuilding Server's Rust path dependency alone does not
rebuild a separately loaded plugin library. Do not mix local modified SDKs with
arbitrary registry binaries to avoid doing that build.

### Testing

Use the smallest checks covering the changed component, then real-library tests:

```sh
# Core: selected plugin's Rust behavior
cargo test -p drasi-computation-sink-sse

# Core: build the required libraries and exercise native network boundaries
make test-native-network

# Core: ordinary/native Host SDK and actual-library integration
make test-host-sdk
```

Some integration tests need an external service or a compatible container engine.
When using Podman, configure that engine's connection for the existing tools;
do not start Docker Desktop as an implicit fallback.
Cross-platform/plugin-version claims require corresponding binary tests.

## FAQ

### Why cdylib instead of dylib?

`cdylib` supports the checked C-compatible interface used here without requiring
Rust symbol/layout compatibility between independently built host and plugin.
Target and interface checks still apply; the library may also require platform
system libraries. "Self-contained" is not permission to skip dependency checks.

### Can plugins use different tokio versions?

Compatible plugins may contain their own Tokio build. Neither side may share
Tokio objects or assume the other runtime's internal layout. Polling, wake and
I/O ownership follow the chosen family's contract.

### What happens if a plugin panics?

Supported boundaries convert unwinding panics to explicit failures and preserve
damage/cleanup state. That is not protection against every possible native-code
failure. Reconstruct damaged components only after cleanup; use process isolation
when the application requires a stronger crash boundary.

### Can I debug plugins?

Use normal shared-library debugging tools such as LLDB/GDB and the supported
logging configuration. Record the actual loaded path, hash, target, SDK interface
and source revision. Debugging the rebuilt host with an old plugin file is not
debugging the new plugin implementation.

### How do I test a plugin in isolation?

Test the Rust implementation directly, then separately build the dynamic library
and exercise its real Host proxy, malformed input, cancellation and cleanup.
Direct Rust tests alone cannot prove interface compatibility. See
[native pipeline tests](host-sdk/tests/native_computation_pipeline.rs) and
[ordinary Host integration tests](host-sdk/tests/integration_test.rs).
