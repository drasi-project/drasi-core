# Drasi Plugin Architecture

This guide explains what a Drasi plugin is, which interfaces it implements,
what the host owns, and how plugins are linked statically or loaded from shared
libraries. Use matching Core sources for the host and its plugins: a plugin
built against another SDK revision is not automatically compatible.

## Overview

Drasi has one execution engine, the **ComputationGraph** owned by DrasiLib, and
one plugin model. A plugin is a library of factories built with
[`drasi-plugin-sdk`](plugin-sdk/README.md). A host registers those factories
through the [Host SDK](host-sdk/README.md) and the graph constructs components
from them when a definition needs one.

| Role | What its factories produce | Package names | Loading |
|---|---|---|---|
| Source | Components that publish graph changes from an external system | `drasi-source-<x>` | Static or dynamic |
| Bootstrap provider | Components that supply initial data to a source's subscribers | `drasi-bootstrap-provider-<x>` | Static or dynamic |
| Continuous model | Components that turn input into output, including the Continuous Query | `drasi-continuous-model-<x>` | Static or dynamic |
| Reaction | Reactions and delivery reactions that act on graph changes or query results | `drasi-reaction-<x>` | Static or dynamic |
| Service | Components that run alongside the graph without data ports | `drasi-service-<x>` | Static or dynamic |
| Secret store | Resources that resolve secret references | `drasi-secret-store-<x>` | Static or dynamic |
| Identity provider | Resources that issue credentials to components | `drasi-identity-provider-<x>` | Static or dynamic |
| State store | Indexed and key-value state (`StateStore`) | `drasi-state-store-<x>` | Static only |

The [plugin catalogue](PLUGINS.md) lists the plugins in this repository.

A plugin is a library, a kind identifies an implementation, a role says what
it does, and a component is an instance. A kind is
`<publisher>.<role>/<name>`: `drasi.source/postgres-changes`,
`drasi.continuous-model/query`, `drasi.state-store/rocksdb`. The publisher
owns the namespace; the SDK and Host check its grammar and factory role.
`Role` has eight values, `ComponentRole` five graph roles, and `ResourceRole`
three resource roles. A query is a continuous model with
`Capabilities::continuous_query`, reflected in its descriptor's
`continuous_query` flag, not a separate role. Events and inspection expose
role and kind. See the [glossary](../docs/glossary.md).

**Static linking and dynamic loading are packaging choices.** The same plugin
definition is linked into a host with `PluginLibrary::from_definition` or built
as a `cdylib` and loaded with `drasi_host_sdk::loader::load_plugin_from_path` or
`PluginLoader`. Both paths go through the plugin interface's function tables
and register the same factories. The `dynamic-plugin` feature of each plugin
crate only adds the shared-library export entry points; static linking needs no
feature.

**DrasiLib has built-in application components** that are not plugins: the
application source, reaction and bootstrap provider in `drasi_lib::application`
let an embedding application publish input, receive output and supply initial
data in process. See [application components](../docs/reference/application-components.md).

**Queries run in the query plugin.** DrasiLib contains no query evaluator of its
own. A host registers the query plugin's factory once
(`PluginLibrary::query_factory` passed to `DrasiLibBuilder::with_query_factory`
or `DrasiLib::register_query_factory`); an instance without a registered query
factory refuses queries. The query plugin owns middleware selection
(`drasi_continuous_model_query::default_middleware_registry()`). See the
[query plugin guide](continuous-models/query/README.md).

**Durable state is graph-owned and stored through state stores.** Plugins do
not bring their own storage:

- durable source admission: a source declaring `admission` publishes through a
  persistent QoS journal: a graph-owned `qos` resource entry with `admission`
  recovery, bound to the source's `admission` slot, with QoS pipes on its
  outgoing edges;
- component state: sources and reactions keep their own resume or deduplication
  state with `HostServices::component_state`, committed atomically and, for a
  source with admission, together with an admitted event;
- delivery progress: the Host's delivery runner keeps its ledger in the
  reaction's own bound store; transactional delivery commits its business
  state with that ledger, not with a producer's independent transaction;
- query storage: a query names a state store registered on its
  DrasiLib instance.

```mermaid
flowchart TD
    Application["Embedding application or server"]
    Host["Host SDK: verify, load and register plugins"]
    Graph["DrasiLib: ComputationGraph"]
    BuiltIn["Built-in application components"]
    Plugin["Plugin library (static or dynamic)"]
    Query["Query plugin"]
    Engine["Core query evaluator"]
    Resources["Secret store, identity provider and state store resources"]

    Application --> Host
    Application --> Graph
    Host --> Plugin
    Host --> Query
    Graph --> BuiltIn
    Graph -->|"Host proxy, bounded operations"| Plugin
    Graph -->|"Same continuous model contract"| Query
    Query --> Engine
    Graph --> Resources
```

Graph processing runs in graph-owned tasks. A plugin's own I/O runtime does not
become another scheduler.

## Crate responsibilities

Paths are relative to the Core repository.

| Package | Location | Responsibility |
|---|---|---|
| `drasi-core-types` | `core-types/` | Shared values and provider descriptions, without an evaluator |
| `drasi-contracts` | `components/contracts/` | Messages, identities, schemas, codecs and worker primitives shared by plugins and the host |
| `drasi-plugin-abi` | `components/plugin-abi/` | Versioned C-compatible tables and extension entry points |
| `drasi-plugin-sdk` | `components/plugin-sdk/` | Plugin-side traits, factories, exports, operation handling and the conformance kit |
| `drasi-host-sdk` | `components/host-sdk/` | Loading, verifying and registering plugins, proxies, provider resources and management recipes |
| `drasi-lib` | `lib/` | Graph ownership, query authoring, lifecycle, built-in application components and injected storage |
| `drasi-core` | `core/` | Query algorithms and transaction and index machinery |
| `drasi-query-common` | `components/query-common/` | Query configuration and canonical results shared by the query plugin and DrasiLib |
| `*-common` | `components/<x>-common/` | Protocol, mapping and SQL logic shared by a system's plugins |

Plugin code must not depend on `drasi-lib`, the evaluator or the parsers. The
query plugin is the one evaluator-dependent exception. `make
check-plugin-dependencies` enforces this, and refuses dependencies on the
retired crates kept in `components/legacy/`.

## Plugin interfaces

### Components

A plugin exposes factories for `PluginSource`, `PluginContinuousModel`, `PluginReaction`
and `PluginService`; each component also implements `PluginComponent`. The
factory describes its configuration, ports, schemas, completion behaviour and
the capabilities it actually implements. Construction is configuration-only;
activation and I/O belong to lifecycle operations.

Reactions and continuous models may opt into input-binding updates: the graph then
supplies the actual producer endpoints and streams before startup and at
processing boundaries, including after rebinding. Snapshot replacement is
declared per reaction input port and must match the handlers the reaction registers.

Start with the [plugin SDK guide](plugin-sdk/README.md) and the guide for the
component's role: [sources](sources/STANDARD.md),
[bootstrap providers](bootstrap-providers/STANDARD.md),
[continuous models](continuous-models/STANDARD.md) and
[reactions](reactions/STANDARD.md). Network plugins share the
[network contract and limits](network-common/NETWORK.md).

### Bootstrap providers

Bootstrap providers are negotiated through the bootstrap extension
(`PluginBootstrapProvider`, quiescent or durable). A provider is a graph node
connected to its subscribers' `bootstrap` inputs; a paired provider is opened by
its source's coordinator so that the snapshot and the change stream meet
without a gap. The coordinator serves every subscriber of its source, and can
also catch a returning subscriber up from the source's history. Delivery reaction factories use the `delivery_reaction` extension. An
interface being available in the SDK does not mean every connector supports it.

### Secret stores, identity providers and state stores

Plugins publish **provider factories** next to component factories
(`PluginDefinition::with_providers`, `ProviderFactoryMetadata` with a
`ResourceRole`: `secretStore`, `identityProvider` or `stateStore`). Secret stores and identity
providers cross the `drasi_plugin_providers` extension (factory
list, pure `validate`, configuration-only `create`, and a provider handle with
polled OPEN, concurrent REQUEST and CLOSE operations), so they load statically
or dynamically. State stores are linked in process only
(`drasi_state_store_rocksdb::provider::plugin()`,
`drasi_state_store_garnet::provider::plugin()`).

The Host turns each into a resource of purpose `SecretStore`, `Identity` or
`StateStore`, named by kind in `secretStore`, `identityProvider` and `stateStore`
recipes. An instance can have several named secret stores. Identity providers
deliver username and password, token and certificate credentials at START and
on demand (`HostServices::credentials`). Request and reply payloads are bounded
named MessagePack defined per resource role (`plugin-abi/src/{secret_store,identity}.rs`).
`ProviderFactory`, `ProviderHandle` and related public type names, as well
as the ABI `providers` extension, deliberately remain. Definitions declare
`stateStores` and select one with `stateStore`; a store's purpose is
`ResourcePurpose::StateStore`, state kept in it is `ResourcePurpose::State`.
See [resource plugins](host-sdk/README.md#resource-plugins-secret-stores-identity-providers-and-state-stores).

## Loading

### Loading sequence

1. The application selects its plugin directory or links plugin definitions.
   Resolving and downloading published plugins (OCI registries, lockfiles) is
   a separate, explicit step.
2. Verification and allowlisting happen before a library is opened. Reading
   metadata executes the library's code, so a metadata-only read is not a
   sandbox.
3. The Host SDK reads the library's ABI marker and metadata and validates
   target, versions and capability tables. A library of any other ABI
   fails with an "unsupported plugin ABI" error; a malformed declaration is an
   error, never skipped.
4. `PluginRegistry::register_plugin` registers the component,
   bootstrap and provider factory proxies with their configuration schemas.
   Factories construct components when the graph needs them.
5. The graph owns activation, processing, observations and cleanup. Libraries
   stay pinned for the life of the process; removing a component does not
   unload its code.

See [directory loading](host-sdk/src/loader.rs),
[library loading](host-sdk/src/plugins/library.rs) and
[registry assembly](host-sdk/src/plugin_registry.rs).

### Entry points

A plugin library exports `drasi_plugin_metadata` and
`drasi_plugin_entry`, plus separate extension tables: configuration, plugin information (presentation and
build provenance), providers, logging, management, activation credentials,
recovery, position policy, bootstrap, bootstrap coordination, delivery reaction,
batching, source schema, output reads, output follow and telemetry. Host
services such as admission, component state and credentials are bound at
construction (`ServiceBindings`). The [plugin ABI guide](plugin-abi/README.md)
describes them. Use `export_plugin!` rather than writing these by
hand.

The `drasi_plugin_info` extension carries the plugin's
and its factories' display name, description and icon, and its build provenance
(SDK and core versions, git commit, build time). Metadata-only scans read it
without calling the entry; listings (`PluginKindEntry`,
`PluginRegistry::kinds`) include component, bootstrap and resource
kinds with their presentation.

The telemetry extensions evolve through separate V1 to V4 exports: V3 adds
transient handled-branch ownership transport and V4 query instrumentation,
without changing earlier tables or persisted payloads.

### Version validation

Package versions, component configuration versions and the binary interface
version serve different purposes; do not substitute one for another. Every
plugin declares its published `name` and `abi-version` in
`[package.metadata.drasi-plugin]`, and the export macro embeds the binary
marker `drasi-plugin-abi=<version>`. Publication and registry
resolution use the declared ABI and the marker, never the package version.
Published metadata records `package` and `name`; OCI uses
`io.drasi.plugin.name`. A role-named package may register only that role;
a multi-role package such as `drasi-mock` carries no role in its name.

| Host interface | Accepted plugin interface |
|---|---|
| Plugin ABI 0.1.0 | Same major and minor (0.1) while pre-1.0, matching target and wire version 1; rejected before any callback otherwise |
| From version 1.0 of the ABI | Same major with an older or equal minor; tables grow only by appending fields |
| Missing metadata, wrong target, other ABI or unknown interface | Rejected; a compatible layout is never guessed |

The ABI stays at 0.1.0 until versioning needs managing. Advertised capabilities
and extensions are validated separately and must match the implemented tables.

## FFI boundary

Here **FFI** means the checked C-compatible interface between independently
built libraries. Rust memory layouts are not part of that contract.

### Payloads

Metadata and configuration are JSON. Wire version 1 carries typed envelopes and
bulk byte buffers as named MessagePack records. The persisted envelope
representation is a separate contract; changing the transport encoding does not
authorize rewriting saved state. A pointer to a `SourceChange`, trait object or
`bytes::Bytes` from another build is never a valid payload. Use the shared
codecs, and do not truncate, drop decode failures or read a damaged snapshot as
empty.

### Tables and operations

Tables carry validated headers and function pointers; opaque state stays owned
by its producer. The SDK turns asynchronous work into an operation handle with
cooperative poll, wake, cancel and release functions, and the Host proxy adapts
those operations to graph traits. No Rust `Future`, `Arc`, trait object, storage
owner or task-local crosses the interface. Copy one-call borrowed input before
deferred work, and release transferred output through its producer even when
decoding fails.

### Ownership and the shared allocator

Buffers and handles are retained and released by producer-side callbacks. The
Host's `ReceivedBytes` borrows the producer's immutable result allocation and
releases it exactly once; it never frees a foreign Rust container. Host and
plugins must still share the System allocator, so the workspace forbids custom
global allocators ([cargo-deny](../deny.toml)). See
[issue #378](https://github.com/drasi-project/drasi-core/issues/378).

### Host services

The Host lends narrowly scoped services to a plugin, never the graph or its
storage owners. A factory declares the services it needs once in
`Capabilities::services` and receives them at construction in `ServiceBindings`.

| Service | What it provides | What it does not promise |
|---|---|---|
| Admission | Bounded publication through the outgoing journal, stable identity and uncertain outcomes | Arbitrary storage access or destination completion |
| Component state | Durable component-scoped key-value state in the state store, committed atomically, erased with the component | General shared storage |
| Read-only source progress | The source's own port view of its subscribers' saved positions, and cancellation-safe subscriptions | Permission to advance another owner's progress |
| Bootstrap | Query-owned providers, bounded snapshot polling and borrowed initialization-state requests | A second bootstrap executor, or partial snapshots treated as complete |
| Source and bootstrap coordination | One source-owned initialization engine, query-scoped bootstrap handles and catch-up for returning subscribers | Application SQL access or a process-global registry |
| Source data schema | Bounded reads of the active source's catalogue | SQL access or substitution of configuration metadata |
| Output snapshot, replay and follow | Per-output providers over the component's own state, bounded answers and leases that end on stop, restart and release | A shared row store or unbounded streaming |
| Delivery reactions | The Host's delivery runner, retries and completion state; borrowed transactional state when selected | An independent plugin commit or atomic remote effects |
| Telemetry V1 and V2 | Operation context, completed spans and logs, metric registration and host sampling | Plugin-owned exporters or Rust layouts across FFI |
| On-demand credentials | Bounded credential requests to the bound identity resource during an activation or an erasing dispose | Provider objects, cached credentials, or requests outside the activation |

A transactional participant has no commit operation; the transaction owner
commits or rolls back. The [plugin SDK guide](plugin-sdk/README.md#host-services)
describes each service.

Every current state store provides `indexedState` and `keyValueState`; a
temporary store keeps both and loses only `persistence`. The Host adds
`indexedState` requirements for `processing` and `keyValueState` for `state`,
`source_progress`, `input_progress` and `delivery`. Resource handles built
by hand must carry `drasi_lib::graph::state_store_claims(store.as_ref())`.
The complete M1.h mapping, including declared queries and shared QoS, is in
[capabilities](../docs/reference/capabilities.md#state-store-services-and-slot-requirements).

## Runtime model

### Tokio runtimes

The SDK owns one process-lifetime I/O runtime per plugin definition, statically
linked or loaded, entered while the host polls that plugin's futures so timers
and sockets have their own drivers. Its worker count defaults to one and is set
by `PluginDefinition::with_io_workers`, which `DRASI_PLUGIN_WORKERS_<PLUGIN_ID>`
and then `DRASI_PLUGIN_WORKERS` override. It does not schedule graph
processing; the host decides when each component operation runs. Plugins may
contain their own Tokio build; neither side shares Tokio objects with the
other.

An `extern "C"` entry point is synchronous, but a call can return an operation
handle whose future the host then polls asynchronously. No OS thread blocks
until the work finishes.

There is no fixed cost per plugin call: serialization, allocation, scheduling
and work granularity all matter. Measure the actual path.

### Lifecycle

The graph owns a component's initialization, its activations and its final
disposal:

```text
construct → initialize
              start → [pause → resume] → stop → start → stop
              dispose(reason, Preserve | Erase) → final release
```

`PluginComponent`'s six hooks (`initialize`, `start`, `pause`, `resume`, `stop`,
`dispose`) are required and take typed contexts carrying the operation ID,
cooperative deadline and cancellation token; passive components opt in with
`passive_lifecycle!`. A pause that cannot be honoured returns `unsupported`,
never a no-op.

- Initialize once per constructed object. A stopped object stays initialized;
  restarting it does not reconstruct, initialize or dispose it.
- Failed initialization prevents start and still requires disposal. Failed,
  timed-out or cancelled cleanup keeps the owner and its unfinished work for
  retry and blocks conflicting restart or replacement.
- Stop settles activation work according to the delivery contract; a preserving
  dispose does not delete persistent data. Committed-progress readers become not
  ready during graceful cleanup.
- Destructive removal runs stop, then dispose with `DisposeReason::Removal` and
  `StateIntent::Erase`, for every component. `erases_owned_state` declares
  external state the plugin erases; it is not permission to remove a component.
  Erasure must be idempotent because a failed dispose is retried with the same
  reason and intent. Shutdown and initialization-failure disposal preserve
  state.

Updates are separate from the lifecycle. The factory's pure `assess`, or an
instance's optional `PluginManagement::assess`, returns an `Assessment` with an
`UpdateBoundary` (Pause, Stop or Replace). The host establishes that boundary,
then calls `apply` for Pause or Stop; Replace disposes the old object and
constructs a new one. `Refused` and `Failed` leave the object unchanged;
`Damaged` leaves it failed without automatic replacement.

SDK operations record panic damage, refuse further normal work on a damaged
component and allow cleanup. No boundary can contain `panic=abort`, memory
corruption or code that never yields.

Use the shared owned-worker helpers in
[`drasi_contracts::runtime::workers`](contracts/src/runtime/workers.rs): register before
spawning, keep handles through cancelled waits and timeouts, and await cleanup
before replacement.

## Logging and tracing

Plugins log through the `log` facade. `export_plugin!` exports the
logging extension (`abi::logging`): right after loading, the Host hands the
library a forwarding callback with its current level, and the library returns
a table whose `set_max_level` changes that level later.
`drasi_host_sdk::plugins::set_max_log_level` applies a new level to the
Host's facade and every loaded library; statically linked plugins share the
Host's facade. No plugin may replace the embedding application's global logging
configuration. Spans and metrics use the telemetry extensions described in the
[plugin SDK guide](plugin-sdk/README.md#telemetry-registration-foundations).

## Writing a plugin

A plugin crate declares both library types, the `dynamic-plugin` feature and
its plugin metadata:

```toml
[lib]
crate-type = ["lib", "cdylib"]

[features]
dynamic-plugin = []

[package.metadata.drasi-plugin]
abi-version = "0.1.0"
name = "example"
```

Implement `PluginComponent` and the processing trait, then a
configuration-only `Factory`. Register factories, schemas and providers in a
`PluginDefinition` returned by a public `plugin()` function, and export it with
`export_plugin!` behind `#[cfg(feature = "dynamic-plugin")]` so a
static build has no duplicate symbols. The [counter source](sources/counter/src/lib.rs)
and the [SSE reaction](reactions/sse/src/lib.rs) are small complete examples.
Package names follow the type folder (`drasi-source-<x>`,
`drasi-reaction-<x>`, ...), and a system's source and bootstrap provider share
element identity and type mapping through a `*-common` crate.

### Configuration schemas

Factory metadata supplies a typed field schema, including object members, array
and map items and conditional requirements. The optional `configuration-v1`
extension adds descriptions, defaults, limits, allowed values and `x-ui:*` form
hints at every level. The Host renders it as JSON Schema
(`PluginComponentFactory::configuration_schema`) for discovery and API
surfaces. Secret and environment references may appear at any depth and are
resolved by the host. Constructors still validate relationships between fields
and resources. See [configuration descriptions](plugin-sdk/README.md#configuration-descriptions).

## Build and test

From the Core repository:

```sh
cargo run -p xtask -- list-plugins
make check-plugin-dependencies
make build-test-plugins
```

`make build-test-plugins` builds every plugin library with the test fixtures.
`cargo run -p xtask -- build-plugins` (`make build-plugins`) builds and stages
plugin artifacts under the target profile's `plugins` directory.

Build one plugin as a shared library:

```sh
cargo build --lib -p drasi-reaction-sse \
  --features drasi-reaction-sse/dynamic-plugin
```

Test the Rust implementation directly, then the loaded library through its real
Host proxy:

```sh
cargo test -p drasi-reaction-sse
make test-network-plugins
make test-host-sdk
make test-dynamic-plugins
```

The SDK's conformance kit (`drasi_plugin_sdk::testing`, feature `test-support`)
runs the standard lifecycle, erase, configuration and update scenarios against
a source or reaction factory, linked or loaded. Container-backed tests need a
Docker-compatible engine; with Podman, configure its connection for the
existing tools.

## FAQ

### Why cdylib instead of dylib?

`cdylib` supports the checked C-compatible interface without requiring Rust
symbol or layout compatibility between independently built host and plugin.
Target and interface checks still apply, and the library may need platform
system libraries.

### What happens if a plugin panics?

Supported boundaries convert unwinding panics into failures and keep the
damage and cleanup state. That is no protection against every failure in
plugin code; use process isolation when an application needs a stronger crash
boundary.

### How do I debug a plugin?

Use normal shared-library debugging tools such as LLDB or GDB and the plugin's
logging. Record the loaded path, hash, target, ABI and source revision:
debugging a rebuilt host with an old plugin file does not debug the new plugin.

### How do I test a plugin in isolation?

Test the Rust implementation directly, then build the shared library and
exercise its Host proxy, malformed input, cancellation and cleanup. Direct Rust
tests alone do not prove interface compatibility. See the
[plugin pipeline tests](host-sdk/tests/plugin_pipeline/main.rs) and the
[conformance tests](host-sdk/tests/plugin_conformance.rs).
