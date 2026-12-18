# Plugin SDK

The SDK for writing Drasi plugins. It uses `drasi-plugin-abi` **0.1.0** with
**wire version 1**, independent of workspace package versions. While the plugin ABI major is 0, every minor version is breaking, so a host
accepts only a plugin whose ABI major and minor both equal its own. From
1.0, a host accepts the same major with an older or equal minor. Hosts reject
every other ABI version and any unknown wire version.

## Authoring

A plugin exports configuration-only factories for this SDK's `PluginSource`,
`PluginContinuousModel`, `PluginReaction` and `PluginService` interfaces. A plugin
depends on this SDK alone: shared messages, schemas and codecs are
`drasi_plugin_sdk::contracts` (the `drasi-contracts` crate), and graph and
result values are `drasi_plugin_sdk::types` (`drasi-core-types`). Each item
has one path: the authoring API and the Host services at the crate root, the
configuration schema in `config`, lifecycle contexts in `lifecycle`, the
create/update/declare requests in `wire`, and the conformance kits in
`testing` (feature `test-support`): `SourceConformance`,
`ReactionConformance`, `ContinuousModelConformance`, `ServiceConformance`,
`BootstrapConformance`, `PairedBootstrapConformance`,
`StateStoreConformance` (also feature `state-stores`),
`secret_store_conformance` and `identity_conformance`, with `TestHost` for
the Host services a factory declares. `use drasi_plugin_sdk::prelude::*;`
imports the items most plugins use. The `__host` module is the Host SDK's
internal marshalling, not plugin API. None requires the graph runtime, query
evaluator or query parsers.

1. Implement `PluginComponent` and the appropriate processing trait, including
   the real `PluginComponent::configuration()` persistence hook.
2. Implement this SDK's `Factory`. Its `metadata()` declares implementation and
   configuration versions, the published contract of its configuration, fixed port/schema descriptors, reaction
   completion and explicit `Capabilities`, including `Capabilities::services`:
   the Host services its components are constructed with (see "Host services"
   below). `FactoryMetadata::source`, `::reaction`, `::continuous_model` and
   `::service` declare version `1` of the implementation and its configuration
   with the conventional graph-change ports (`in`, `out`; a service has none);
   the definition refuses a configuration key that is not lowerCamelCase, for
   every factory role; `with_capabilities` and
   `with_ports` replace the defaults (`BootstrapFactoryMetadata::new` does the
   same for bootstrap factories):

   ```rust,ignore
   fn metadata(&self) -> FactoryMetadata {
       FactoryMetadata::source(MY_SOURCE, &self.configuration())
           .with_capabilities(Capabilities { management: true, ..Capabilities::default() })
   }
   ```

   The identity, configuration and ports are validated by
   `PluginDefinition::new`, so the declaration needs no `expect`. Its required
   `configuration()` returns the component's `config::Schema`, which
   describes every field; `metadata()` publishes the same schema.
   Its synchronous `create()` receives a `CreateRequest`, a `ControlSender` and
   every bound Host service together (`ServiceBindings`), returning a
   `CreatedComponent`. Its
   required, pure `declare(&DeclareRequest)` returns the instance's
   `InstanceDeclaration` from the creation request, the component descriptor
   and the claims of resources bound to each slot (for example `admission` or
   `processing`; `bound_persistence("processing")`): the capabilities it
   provides and requires at its sites (`persistence` of the component,
   `outputIdentity(volatile|durable)` and `replay` of an output,
   `exactlyOnceDelivery` or `outputIdentity(volatile)` of an input,
   `persistence` of a slot) and its relational facts. No I/O, resources or
   construction. The Host forwards the answer unchanged (ABI
   `FactoryVtable::declare`) and the graph matches claims when it binds edges
   and resources. `DeclareRequest` helpers cover the common cases
   (`source_declaration`, `progress_source_declaration`, `volatile_outputs`,
   `volatile_continuous_model`, `unkeyed_reaction`, `delivery_reaction`).
   A delivery reaction must declare its keyed inputs; one that offers `atLeastOnce`
   reads its own `deliveryGuarantee` configuration.
   Every claim must lie within the four lists the kind publishes with
   `FactoryMetadata::with_kind_capabilities` (`may_provide`, `may_require`,
   `always_provides`, `always_requires`; `wire::kind_lists` has the lists of
   the common cases). `PluginDefinition::new` validates the lists, and the SDK
   checks each declaration against them when it is made: a claim outside them
   is a plugin defect, never a refusal of the configuration.
   The SDK fills in the instance's configuration fingerprints from the
   schema's change marks (`Field::change`: unmarked fields are `state`, a
   `runtime` change needs only a restart, a `live` change neither) unless the
   plugin supplies them. Derived settings (`x-drasi-derived`) and secrets
   never enter a fingerprint. Raise `FactoryMetadata::with_fingerprint_version`
   when the meaning of the configuration changes; a changed version counts as
   a state change.
   Rules the schema cannot express (which `startFrom` values a kind accepts,
   one setting bounding another) refuse in `declare`: the configuration
   parsing `create()` runs, minus construction. DrasiLib asks it before
   committing a change that adds or updates the component and the Host before
   building it, with values resolved then. Secrets are placeholders at
   `DeclareRequest::unresolved`; the request carries the graph's inputs for a
   factory that binds them and the bound resources' claims
   (`bound("admission")`). A refusal names its setting with a
   `ConfigurationRefusal` in the error's chain (`ConfigurationRefusal::at`,
   `ensure`, `RefusesSetting::at_setting`), so a definition is refused at
   `<section>.<name>.config.<field>`; a rule about a secret setting must name
   it, since only such a refusal of a placeholder is ignored.
3. Register factories and executable schemas in `PluginDefinition::new`. It
   validates each factory's declaration when the plugin is defined: role rules
   and contradictory service combinations, every configuration field
   described, and each factory-level implementation (`activation_credentials`,
   `bootstrap_coordination`) present exactly when its capability is declared. A library that claims a capability it does not
   implement is refused at load, never at first construction.
   A reaction that can replace its state from a snapshot returns a
   `SnapshotReader` from `PluginReaction::snapshot_reader(port)` for each such
   input (no I/O, fixed at construction) and lists exactly those ports in
   `Capabilities::snapshot_inputs`. Export rejects duplicate, unknown,
   output-direction or non-reaction claims, and any construction whose handlers
   differ from the list; snapshots on an input without a handler fail.
   Each such input also gets a bootstrap input (`FactoryMetadata::bootstrap_ports`),
   so the graph connects it to its producers' current contents exactly as it
   does a continuous model's bootstrap (`bootstrap` and an input's `initialState`
   decide whether it asks). At each start, before any change, the Host hands
   the handler each producer's current contents as that producer's snapshot
   envelopes, on the stream its changes arrive on: the first of a stream in an
   activation replaces what the reaction holds for it and later ones add to it;
   a producer whose contents are empty gives one envelope with no operations,
   and a producer with no state gives none. Then, still before any change, the
   Host ends each snapshot input's starting state
   (`SnapshotReader::complete_starting_state`, ABI `SNAPSHOT_COMPLETE`),
   also when it handed over none. The changes the snapshot already covered
   are not delivered.
4. Export only behind the plugin's `dynamic-plugin` feature:

```rust,ignore
use std::sync::Arc;
use drasi_plugin_sdk::{PluginDefinition, export_plugin};
use drasi_plugin_sdk::contracts::GraphChangeCodec;

fn definition() -> anyhow::Result<PluginDefinition> {
    PluginDefinition::new(
        "example/native",
        env!("CARGO_PKG_VERSION"),
        vec![Arc::new(MySourceFactory), Arc::new(MyContinuousModelFactory)],
        vec![GraphChangeCodec::schema()],
    )
}

#[cfg(feature = "dynamic-plugin")]
export_plugin!(definition());
```

`export_plugin!` evaluates the definition once, when the Host first reads the
plugin's metadata. If it fails (or panics), the exported symbols return that
error, and the Host refuses the library with "plugin definition failed: ..."
and logs it. Build the definition with `?`; a plugin test can call
`testing::exported_metadata(drasi_plugin_metadata)` to see the same error.

### Runtime-independent implementations

Replace runtime-only imports with `contracts` data types and
the SDK's `PluginComponent`/processing traits. A source receives only a
`SourceProgressView`, not the host's `QuerySourceProgress` owner. It declares
`replay_retention()` separately when needed; the SDK still verifies the exact
negotiated reader and subscriber identity. Bootstrap factories describe their
output (`BootstrapFactory::describe`) and return a `PluginBootstrapProvider`:
a `QuiescentBootstrapProvider` or a `DurableBootstrapProvider`, every hook
required. Graph-local control handlers, admission owners,
query APIs and construction contexts are intentionally absent from these
plugin-side traits.

The Host SDK adapts the binary operations to graph-owned interfaces; there is
no second executor. Build the host
and plugin libraries from matching sources; the ABI layout version alone does
not establish compatibility with the current data definitions.

Use `make check-plugin-dependencies` to ensure an independently selected
plugin build cannot regain an engine/runtime dependency through a helper crate.

### Telemetry registration foundations

`telemetry` re-exports the shared catalogue, policy, validation types and
`MetricRegistrationContext`, with the `metrics` facade handles. Statically linked
integrations use a context supplied by the host, shared with every other graph
using that recorder. The host supplies component scope and plugin kind;
`context.plugin(...)` derives the plugin namespace from that kind and a validated
leaf name. Additional labels cannot override identity or introduce generation,
trace IDs, sequences or raw error labels.

Register/cache handles after host recorder setup, not from an unconfigured
global facade. Disabled or excluded collection returns no-op handles without
registration. Recorder callbacks run only after shared validation and atomic
conflict/capacity checks, independent of trace sampling.

Telemetry V2 adds completed spans, logs, and scoped metric callbacks to
the context-only V1 interface, without changing V1/base tables. A cdylib never shares
the host's Rust context, pointers or recorder. Use `ScopedMetricEmitter::current()`
inside a bound factory; static factories can use
`ConstructionContext::plugin_metrics(kind)`. Register handles once, then clone
them into owned workers. Raw `MetricRegistrationContext::plugin` retains its
older, unfenced recorder semantics and is not the scoped component API.

The host derives a plugin namespace from the implementation identity
(ASCII letters lowercased; separators become `-`). For
`drasi.source/test-telemetry`, a leaf `frames_received` becomes
`drasi.plugin.drasi-source-test-telemetry.frames_received`. Use the
same host-assigned kind for a direct static integration. Additional labels
cannot override host identity.

Within one binding, `increment(d)` adds to its local total and forwards `d`.
`absolute(v)` forwards only `max(v - local_total, 0)`. Replacement starts a new
local total without resetting the stable host counter: A reports 100, B reports
10, and the host total is 110. Repeated/older totals add nothing. Custom gauges
start at zero and reset on retirement; re-registration does not reset them.
Histogram observations are unsampled. Late updates are rejected and diagnosed.
These rules do not change framework checkpoint gauges or snapshot APIs.

Run `cargo run -p drasi-plugin-sdk --example scoped_metrics --locked`
for a small internal frame/decode example. Its component helper uses identical
scoped counter/histogram handles in both build modes; it measures failed decode
attempts too, returns the original decode error, and records no frame contents.
It does not duplicate graph publication/processing or end-to-end measurements.

The graph now owns source publication, processing/handling, lifecycle and
acceptance observations in both build modes. Do not duplicate those wrappers
inside a component. A batch callback receives the graph-created batch
operation context, selected from all callback inputs before sampling; each input
keeps its separate carried context. Internal plugin spans become children of
that operation when the negotiated capture binding is enabled, including
propagation of unsampled decisions. The SDK captures ordinary `tracing`
instrumentation; components must not install a competing logger,
subscriber, recorder or exporter. Plugin library-local raw metric macros are
explicitly unattributed; use scoped handles rather than guessing an instance.

### Portable execution context

The SDK re-exports `ExecutionContext`, `TraceContext` and `ExecutionScope` under
`telemetry`. Inputs and outputs have a transient `execution_context` field.
Use constructors instead of old two-field struct literals; explicitly preserve
an input's context when forwarding, or call `with_current_context()` on an output
produced under the current operation. Raw constructors are context-free. The
host fills a missing processing-output context from that callback's actual
operation; it never borrows a later unrelated caller's trace.

For sources receiving distributed tracing metadata, the shared SDK owns W3C
extraction and validation. Pass the transport's `traceparent` and optional
`tracestate` bytes to `ExecutionContext::from_w3c_headers`, or bind a receiving
`ExecutionScope` with `with_w3c_headers`:

```rust,ignore
let request_scope = receiver_scope.with_w3c_headers(traceparent, tracestate);
request_scope.scope(async {
    // Publication captures this event's incoming context, not the listener's.
    publish(output.with_current_context()).await
}).await
```

The incoming trace ID, sender's span ID, sampling flags and bounded trace state
are preserved. Framework spans get new local span IDs under that remote parent.
Unsampled parents remain unsampled. Missing context clears any earlier parent;
malformed metadata logs a warning and leaves the event context-free so ordinary
ingestion continues and enabled framework tracing can start a fresh trace.
No exporter or OTel feature is required. HTTP headers and gRPC metadata use this
same API, including batches, webhooks, streams and durable admission. A stream's
request metadata applies to every event in that stream. Other source transports
can supply the same carrier or construct `ExecutionContext::new(TraceContext)`
from their documented metadata; arbitrary payload fields are not inferred.
Sources with no incoming carrier (for example database CDC without producer
trace metadata) retain normal new-root behavior. Context stays transient and
does not enter event payloads, WAL records or receipt digests.
The host uses the negotiated context transport for source `next()` even when
the caller is context-free and local span collection is disabled: a source
can discover a parent only after receiving an external event. Base-only
plugins retain their existing context-free operation path.

Use the shared `spawn_owned_component_worker` for a long-lived worker: it
captures the component binding but clears the startup parent. A bounded child
operation, such as a snapshot, uses `spawn_owned_scoped_worker` or
`spawn_owned_scoped_blocking_worker`. Alternatively capture an `ExecutionScope`
explicitly and use `scope.scope(future)` or `scope.in_scope(closure)`.
Worker queues must retain each item's `ExecutionContext` and restore it using
the receiving worker's binding, not one context captured at worker startup.
The helpers restore state on suspension and cancellation/drop; never hold an
entered-span or context guard across an await.

Bootstrap and scheduled/replay framework spans remain host-owned. A wakeup is
not proof that work exists, and saved output replay is not new evaluation.
Do not persist trace context with snapshots, future-queue items, output records,
or producer progress. Span export additionally requires a host-owned
`PluginSpanCollector`; metrics/logs remain independent of it.

With a V2 binding, the SDK uses a bounded library-local capture subscriber and
portable context adapter; it needs no OTel feature or exporter. The older V1
path can still use the SDK's optional `otel-context` adapter with a plugin-local
test/application tracing layer. No host globals are replaced in static builds.

`export_plugin!` exports the `drasi_plugin_telemetry` table, part of the
plugin ABI table set: execution-context operations, the shared telemetry
scope, handled-time timing and query observation. Contextual creation and
operation capsules contain unchanged base payload bytes and separate bounded
context records. Batch operation context is distinct from every input context.
Admission and delivery reaction callbacks use the same context frames. The
table's `capabilities` advertise context, span, log, metric, timing and query
observation support. A malformed table is refused.

The optional `drasi_plugin_telemetry` extension transports
handled-branch timing ownership through host callbacks and separate bounded
frames. It leaves V1/V2/base tables and payload meanings unchanged. Only opaque
owner/lease identities cross the boundary, never a clock, `Instant`, Rust
ownership object or recorder. The host owns starts and measurements. The SDK
acquires carriers when importing input; returned buffers retain output ownership
until the host imports or discards the reply. Scoped polling, cancellation/drop,
retained inputs and emission continuations keep this ownership local to its actual
owner. Host callback contexts are retained separately.

Forward the actual input/current `ExecutionContext`, including its transient
timing and query-output attribution. Do not create an origin in a plugin or
manufacture one for replay/bootstrap/scheduled output. Explicitly use an
unavailable reason when an output merges multiple unknown origins. A selected
batch trace parent is not every input's timing origin. Timing capacity loss
must not fail the business operation; it becomes unavailable timing. Tracing
and OTel are not required. The runtime metric remains default-off.

Factories require an owning runtime scope for internal collection. Raw/direct
constructor callers outside graph construction must supply an explicit `ExecutionScope::with_plugin_telemetry`
binding; they cannot infer ownership from a process-global "current instance".
Deferred graph-owned resource constructors receive a resource-lifetime binding
before acquisition. These use `component_id=resource/<resource-id>` and semantic
kind `service`; reserve that telemetry namespace when choosing direct host IDs.
Their actual resource generation fences replacement, and their handles retain
the binding through awaited cleanup. No synthetic graph component or framework
resource-throughput metrics are created.
Required metrics fail before construction when their capability is absent.

Query instrumentation uses the telemetry table's query callbacks. Its separate Host query table delegates
allowlisted query boundaries to the host's existing query span and metric
machinery; it cannot register framework metrics. `query_telemetry::QueryTelemetry`
captures the current binding and exposes `enabled`, `begin`, and `event`.
An instrumented Continuous Query must explicitly override
`Factory::supports_query_instrumentation() -> bool`; exporting the SDK's
telemetry table alone does not claim evaluator or phase-hook coverage. The host queries
this opt-in on each validated factory handle before construction.
An observation guard restores both host and plugin scope on each future poll
and cancellation; `finish` releases its opaque handle and dropping an unfinished
guard reports cancellation exactly once. Processing work retains that
scope across host-owned transaction callbacks. Handles are binding/generation
specific and bounded by the existing open-span limits. Missing optional support
is diagnosed; `TelemetrySettings::require_plugin_query_observations()` rejects
an incapable query plugin before construction.

Scope callbacks can enter another observation handle. Re-entering a borrowed
handle through a different nested scope fails explicitly as busy instead of
blocking. Token-map and retirement gates are released before foreign callbacks;
an accepted poll retains its owners, while retirement rejects late updates.

The host span handoff defaults to 1,024 records and 16 MiB encoded bytes with a
64 KiB maximum record; queued, reserved and in-flight work all count. SDK capture
limits open spans to 256 per binding (4,096 per library), with fixed bounds of 64
attributes, 32 events, 32 links and 4 KiB text values. Unsupported/oversized
records are diagnosed, not retried. Target/level filters are supported;
span/field filter directives fail explicitly. Metrics bypass this droppable
queue and run against a nonblocking, nonrecursive host recorder.

Submission reports accepted/full/invalid/closed; accepted does not mean exported.
Host rejection is not counted again by the SDK. Local SDK loss snapshots are
available through `telemetry::plugin_telemetry_losses()`; bound host
diagnostics and collector losses remain readable without metric export.
Stop/join producers before collector shutdown, drain accepted records, then shut
down the host provider. Timed-out/cancelled cleanup retains its owner for retry.

Trace state is limited to 512 bytes/32 members, an encoded context to 1 KiB,
and a capsule to the existing message limit. Sparse sidecars include only
nonempty contexts and validate count, ordering and uniqueness. Batch sizing
charges per-input context conservatively; the host reserves bounded operation
framing space at the message ceiling. Invalid frames fail explicitly.
Old/base-only plugins continue to work without requested propagation; supplied
context or required propagation must not silently disappear.

Rebuild actual cdylibs after SDK changes. `make test-plugin-telemetry` builds the
SDK-only full-telemetry, frozen-V1 and base-only fixtures and tests the actual
boundary, including a no-OTel metric/log run. `make test-plugin-context` builds two
SDK-only libraries (context-capable and base-only) and tests real parentage,
unsampled propagation, operation/input separation, cancellation and compatibility.
It does not build the network/database plugin families.

Declare the dynamic library feature and explicit plugin metadata in the
plugin manifest so `xtask` can discover it:

```toml
[lib]
crate-type = ["lib", "cdylib"]

[features]
dynamic-plugin = []

[package.metadata.drasi-plugin]
abi-version = "0.1.0"
name = "example"
```

Keep `abi-version` equal to `drasi_plugin_abi::ABI_VERSION`, not the
plugin's package version. Constructors and metadata discovery must not perform
I/O, start tasks, activate components or inspect mutable external state. A
factory returns one of:

```rust,ignore
Component::Source(Box::new(source)).into()
Component::ContinuousModel(Box::new(model)).into()
Component::Reaction(Box::new(reaction)).into()
Component::Service(Box::new(service)).into()
```

`CreatedComponent` can additionally carry an `Arc<dyn PluginControlHandler>`.
Ports, role, capabilities, reaction completion, configuration and transaction schemas
are checked against metadata at construction. The SDK supplies plugin provenance;
conflicting author-supplied provenance is an error. `config::PublishedSchema` is the graph's
typed object-field contract, not arbitrary JSON Schema: it checks required keys,
allowed additional fields and field types. The constructor validates any further
domain-specific constraints. Secret fields require host-side unresolved references.

Use the execution interface and role that match the data ports. A component
that consumes changes and publishes changes implements `PluginContinuousModel`
and has role `ContinuousModel`; it cannot relabel itself as a source or
reaction. A reaction that only performs an action uses `PluginReaction`
and need not offer a snapshot. Reading an output must not repeat the action.
A Continuous Query sets `Capabilities::continuous_query = true`; only a
continuous model may set it. The Host sets the descriptor's
`continuous_query` flag (`with_continuous_query`, `is_continuous_query()`),
serialized only when true. Events and inspection report `role` and `kind`,
not a second semantic kind; query logs have role `ContinuousModel`.

Kinds are `<publisher>.<role>/<name>` (for example
`drasi.continuous-model/query`), validated against the factory role.
`name` in Cargo plugin metadata is the published plugin name (package name
without `drasi-`), not a kind. Published metadata carries `package` and `name`,
and the OCI annotation is `io.drasi.plugin.name`. A package named for a role
may register only that role's kinds; a multi-role library uses a role-free
package such as `drasi-mock`. See the [identifier grammar](../../docs/identifiers.md).

`Capabilities::output_progress` describes whether all outputs originate their
own replay progress or relay their inputs' progress. Sources default to an origin
and continuous models to a relay. This declaration is independent of the query flag
and does not itself establish durability or validate a producer identity.

### Object lifetime, activation and temporary pauses

Every `PluginComponent` implements six required async hooks, each returning
`LifecycleResult` and taking a typed context from `drasi_plugin_sdk::lifecycle`:

```rust,ignore
use async_trait::async_trait;
use drasi_plugin_sdk::{lifecycle::*, PluginComponent};

#[async_trait]
impl PluginComponent for MySource {
    fn descriptor(&self) -> &ComponentDescriptor { &self.descriptor }
    async fn initialize(&mut self, ctx: &InitializeContext) -> LifecycleResult { nothing_to_do() }
    async fn start(&mut self, ctx: &mut StartContext) -> LifecycleResult {
        self.activation = Some(ctx.activation_scope());
        Ok(())
    }
    async fn pause(&mut self, ctx: &PauseContext) -> LifecycleResult {
        unsupported("workers cannot be gated")
    }
    async fn resume(&mut self, ctx: &ResumeContext) -> LifecycleResult { nothing_to_do() }
    async fn stop(&mut self, ctx: &StopContext) -> LifecycleResult {
        if let Some(mut scope) = self.activation.take() {
            scope.stop(ctx).await?;
        }
        Ok(())
    }
    async fn dispose(&mut self, ctx: &DisposeContext) -> LifecycleResult {
        if ctx.erases_owned_state() {
            self.erase_owned_state().await?; // idempotent
        }
        Ok(())
    }
}
```

There are no no-op defaults. A component that owns no instance or activation
work opts in explicitly with `passive_lifecycle!()` inside its `#[async_trait]`
impl; it must not run independent workers that produce output while paused.
A component with some hooks of its own lists the passive rest by name, for
example `passive_lifecycle!(initialize, pause, resume, dispose)`.
Every context exposes `scope()` (operation ID, component ID, generation),
`deadline()` and `cancellation()`. Deadlines are cooperative: expiry is neither
completion nor rollback, so check the token and return promptly. Framework
context and services are bound at construction, independently of these hooks.
`StartContext` carries activation credentials when the factory declares them and
`activation_scope()` creates an `ActivationScope` whose `PauseGate` workers can
observe pause. Its `output_sequence_floors()` gives the last sequence each
output port has carried in this process; a component that restarts its
numbering, such as a memory continuous model opening a new epoch, emits above it, so
each port's sequences keep increasing across restarts. The SDK's continuous model
engine does this itself. `StopContext::mode()` is `Drain` or `Abort`.
`ActivationScope::pause(&ctx)` and `stop(&ctx)` take the hook's context and
observe its deadline and cancellation. If the deadline passes first, both return
a retryable error: a pause is withdrawn, and a stop keeps the unjoined workers so
that a retried Stop can join them. `ActivationScope::spawn` registers a worker
as `workers::spawn_component_worker` does: its logs carry the component, and a
worker failure is reported once, when it happens. A panic, or an error the
worker returns before Stop begins, fails the activation with a retryable
processing failure, and Stop logs it at debug and succeeds; only an error a
worker returns while it stops, or a worker still running at the deadline,
fails Stop.

Every failure has one `FailureKind` (`transient`, `permanent`, `configuration`,
`authentication`, `resetRequired`, `unsupported`, `cancelled`; see "Failures"
in `docs/glossary.md`). Return `LifecycleError::retryable`, `terminal`,
`unsupported`, `cancelled` or `LifecycleError::new(kind, cause)`, or wrap a
cause in `contracts::ClassifiedError::new(kind, cause)`, to classify a failure
explicitly. A plain `anyhow::Error` is classified by one rule
(`contracts::failure_kind`): the first explicit kind in the chain wins (a
`ClassifiedError` or `LifecycleError`; an interrupted operation; a worker still
owned after its deadline, `WorkerCleanupError::TimedOut`, which is transient; a
typed `SourceFailure`, whose schema change or lost position needs a reset; a
`DeliveryFailure`; a `CredentialError`, whose refused, missing or invalid
credential is an authentication failure and whose busy or unavailable provider
is transient), and otherwise a transport failure
(`is_transport_failure`: an I/O error or an elapsed timeout) is transient and
anything else is permanent. A configuration the SDK refuses before `create`
has the kind `configuration`. The kind crosses the plugin interface in
`Failure::kind`, and the Host restores it as a typed `ClassifiedError` cause,
so Host callers classify plugin failures with `failure_kind` or `downcast_ref`.
Only `transient` and `cancelled` are retried on the same owner. Keep the cause
in the chain (`.context(...)`), or the rule cannot see it.

The normal order is
`create → initialize → (start → [pause → resume]* → stop)* → dispose → release`.
Call `INITIALIZE` explicitly before the first `START`; successful initialization
is once per constructed object, not once per UUID. Failed initialization is
followed only by `Dispose(InitializationFailure, Preserve)`. Stop retains
instance-lifetime resources for restart. Disposal is final, includes partially
initialized and never-started objects, and must be awaited before ABI release.
Its context carries a `DisposeReason` (`Shutdown`, `Removal`, `Replacement`,
`InitializationFailure`), a `StateIntent` and an attempt number.
The SDK refuses `DISPOSE` while the component is started, starting or stopping
(including after a failed stop) with one message, "dispose requires a stopped
component; stop it (and retry a failed stop) first", before the hook runs; a
component's `dispose` neither checks this itself nor stops itself.
Release/`Drop` only releases references; it never invokes or acknowledges
asynchronous disposal.

Successful duplicate lifecycle requests acknowledge completion without repeating
hooks. Failed or cancelled initialization cannot be retried on the same object;
dispose it and construct a new one. Partial start requires successful stop.
Failed/cancelled stop or disposal retains the cleanup obligation and fences
restart; retry the cleanup rather than treating cancellation as rollback. A
retried dispose repeats the same reason and intent.

Temporary pause/resume retains activation and does not call start/stop.
Output reads and their follow leases stay open through a pause, because the
committed output does not change; an update applied while paused closes them,
and resume opens reads again. A
component that cannot actually settle its independent work returns
`unsupported` from `pause`; it never succeeds as a no-op. Stopping a paused
component does not resume it first. `PluginService::run` remains a processing
operation, not a lifecycle alias. Components with their own workers must
implement the real pause/join/resource behavior required by their plans;
successful passive hooks do not prove draining, persistence or external-effect
completion.
The exporter uses the existing owned operation machinery, fences independent
calls/readers and awaits their settlement before conflicting cleanup. A retained,
unpolled operation still has an owner; hosts must poll or cancel/release it.
The local operation wrapper serializes foreign poll, cancellation and release.
A cancellation handle may be used from another thread, but cannot destroy a
future while its foreign poll is still executing.

### Host services

A factory declares once, in `Capabilities::services` (`HostServices`), which
Host services its components are constructed with:

| Field | Service | Delivered as | Binding |
|---|---|---|---|
| `source_progress` | the source's own port view: the oldest position its running subscribers saved, and its reserved change numbers (source) | `ServiceBindings::source_progress` | optional |
| `source_admission` | Host-owned admission channel (single-output source) | `ServiceBindings::admission` | optional |
| `output_snapshot_reads` | committed snapshots of graph outputs (reaction, continuous model) | `ServiceBindings::output_snapshots` | optional |
| `Capabilities::indexed_processing` | Host-owned indexed processing (continuous model) | `ServiceBindings::processing` | required |
| `delivery_reaction` | Host-owned deliveries (handled reaction) | the SDK's delivery-reaction wrapper | required |
| `reaction_batching` | Host-collected input batches (reaction) | `PluginReaction::batching` | — |
| `bootstrap_coordination` | source/bootstrap coordinator (source) | `Factory::bootstrap_coordination` | — |
| `activation_credentials` | identity-resource credentials pushed at START | `Factory::activation_credentials` | optional |
| `credentials` | on-demand identity-resource credentials | `ServiceBindings::credentials` | optional |

The Host binds any subset of the declared services to one construction and
passes them all through the single ABI create entry (`FactoryVtable::create`
with a `ServiceBindings` table); `Factory::create` receives them together.
The SDK refuses an undeclared binding and a missing required one, and derives
every ABI answer from the declaration: there are no per-service probes or
create entries. Only contradictory declarations are refused, when the plugin
is defined: admission with a progress owner, a delivery reaction with Host-owned
batching, coordination without source progress, and coordination with
component state. A source whose coordinator is bound is constructed by that
coordinator (`PluginSourceBootstrapCoordinator::create_source`) from the same
progress binding and the same bound services, including on-demand
credentials.

```rust,ignore
fn metadata(&self) -> FactoryMetadata {
    FactoryMetadata {
        capabilities: Capabilities {
            services: HostServices {
                source_progress: true,
                activation_credentials: true,
                ..HostServices::default()
            },
            ..Capabilities::default()
        },
        ..
    }
}
fn activation_credentials(&self) -> Option<&dyn ActivationCredentialEndpoint> {
    Some(self)
}
fn create(
    &self,
    request: &CreateRequest,
    control: ControlSender,
    services: ServiceBindings,
) -> anyhow::Result<CreatedComponent> {
    let reader = services.source_progress.map(|progress| progress.reader());
    ..
}
```

### Plugin-owned update assessment and application

Updates are separate from the lifecycle: a change is planned, then applied at
the boundary the host establishes. The plan follows from the fingerprints the
factory's `declare` returns (by default from the schema's
[change marks](../../docs/reference/capabilities.md#fingerprints-and-change-marks)):
a change of the state fingerprint recreates the component with its
state rebuilt (`Rebootstrap`, for a factory that rebuilds its state) or reset
(`Reset`: it starts as a new component does); a change of the runtime
fingerprint alone recreates it keeping its state, or restarts it; a change of
neither recreates it, or applies it where the live object takes it. There is
no factory planner: the live object may only lower the boundary within the
class. Declare the live boundaries the kind's objects take in
`Capabilities::update_modes` (`InPlace`, `Restart`; empty by default):
`Recreate` is always possible and is not listed. Test the classes with
`testing::change_matrix` (each configuration's `FingerprintChange`, or `None`
where the configuration is refused).

`Assessment::supported(boundary, data)` names an `UpdateBoundary` of `Pause`,
`Stop` or `Replace`, stored in metadata and plans as `ComponentUpdateMode`
`InPlace`, `Restart` or `Recreate`, and `data: Preserve | Rebootstrap`. An
answer that is not `Preserve`, or a boundary below the change's class, is not
taken. Metadata and an assessment do **not** establish snapshot/live handover,
downstream reset or storage guarantees. Core owns those checks and must reject
a plan it cannot safely execute.

Pause and Stop boundaries require `Capabilities::management` and instance
management: return `Some(self)` from `PluginComponent::management()` and
implement `PluginManagement`:

```rust,ignore
#[async_trait]
impl PluginManagement for MySource {
    fn assess(&self, request: &UpdateRequest) -> anyhow::Result<Assessment> {
        Ok(Assessment::supported(UpdateBoundary::Pause, ComponentUpdateData::Preserve))
    }
    async fn apply(
        &mut self,
        ctx: &ApplyContext,
        update: &ApplyUpdateRequest,
    ) -> Result<(), ApplyError> {
        self.reconfigure(&update.request.proposed.configuration)
            .map_err(ApplyError::Failed)
    }
}
```

`management` is declared exactly when `update_modes` is not empty, and its
presence is fixed for the object's lifetime. A kind whose objects take no
change live needs no management. The instance `assess` uses live facts but is
side-effect free, and answers `BUSY` while a data or lifecycle operation holds
the object; the host asks again briefly, and an object it cannot ask takes the
kind's cheapest declared boundary within the class, which the instance checks
again when the update is applied.
`ApplyUpdateRequest` carries a stable `operation_id`, the `UpdateRequest`, the
accepted `plan` and optional assessment `fingerprint`, inside the APPLY
operation's MessagePack `LifecycleRequest`. Before calling `apply`, the exporter
validates the request, rejects forged/undeclared plans, never executes Replace
through an instance apply, and re-assesses the locked instance: a different
outcome returns `ApplyError::Refused` with `now_requires` and leaves the object
unchanged. `ApplyContext::boundary()` reports the established boundary.

Pause requires a successfully paused activation; Stop requires completed stop on
the initialized object. Fixed ports, registered capabilities and
construction-time bindings cannot change on a retained object. On success,
`configuration()` must expose the proposed configuration, allowing omitted fields
to expose the factory's published literal defaults. The SDK compares both sides
using only those top-level defaults: it never overwrites explicit values, merges
nested objects, discards extra fields or infers defaults from descriptions.
Without published defaults, equality remains exact. Accepted definitions, update
requests and receipts retain their original spelling; only comparison accounts
for defaults. `ApplyError::Refused` and `Failed` must leave the object unchanged
and may be retried with the same operation identity; `Damaged` retires the
object, which the host stops with `Abort`, disposes and leaves failed rather than
replacing automatically. An interrupted or cancelled apply is never retried on
the same object: only Stop and Dispose remain admissible. Repeating the last
successfully completed intent acknowledges it without a second mutation.
Successful updates still need the appropriate resume/start; they never
initialize/dispose the object.

After a successful APPLY, re-inspect `InstanceMetadata`: `queries` reflects
the current descriptions from the same registered query reader objects, including
an updated outbox capacity. Descriptor, ports, capabilities and provider `Arc`
identities remain fixed; replacing a reader on a retained object is rejected.
The existing read binding and opened provider handles are retained, and both
processing observations and read operations validate against the refreshed
descriptions. Failed/incomplete updates keep the previous inspected descriptions
and leave reads fenced; this does not roll back a partially mutated plugin.
Earlier decoded metadata values are snapshots, so Host-side caches must be
refreshed explicitly after acknowledged success. Metadata refresh itself neither
resets rows nor changes producer epochs.
Current-request validation compares the serialized description, ignoring the
creation-only `update_directive` and `activation_credentials_bound` annotations.
Hosts can retain their exact annotated creation request for retries without
turning an earlier construction directive into authorization for a new update.

For reconstructed creation, the Host may set the local
`CreateRequest::update_directive` to
`UpdateDirective { operation_id: String, plan: ComponentUpdatePlan }`.
`wire::encode_create_request(&request)` preserves this in a separately tagged
MessagePack execution envelope (`update_creation_version: 1`, `request`,
`directive`, and an optional `activation_credentials_version`). Ordinary initial
creation has no directive. All service-aware creation paths decode the same
envelope; activation credentials and reconstruction intent can be combined.

The annotation is serde-skipped in plain `CreateRequest` planning descriptions;
use the construction encoder, not plain `wire::encode`, when creating an object.
Only declared Recreate plans and nonempty operation IDs are accepted.
The factory must carry the directive into the new object's behavior or reject it,
without rewriting user configuration or treating it as permanent deletion.
Only the configuration owner may supply it after accepting/persisting the update
and validating actual data safety. A previous creation directive is not a new
planning authorization. Rebootstrap still requires Core's actual
snapshot/live/downstream proofs, not just this envelope or a declared mode.

### Explicit permanent state erasure

Any role owning removable state/resources can set
`Capabilities::erases_owned_state` and honour `StateIntent::Erase` in `dispose`.
The Host requests `StateIntent::Erase` on every deletion, and on the
replacement of a reset (a state change of a kind that cannot rebuild its
state), whether or not it is declared; a component that owns nothing completes
it as a no-op. Erasure
never covers borrowed/shared host resources; `DisposeContext` keeps the
component's processing and state services open for its duration.

Only an explicit permanent-removal request erases: the host stops the component,
then calls `dispose` with `DisposeReason::Removal` and `StateIntent::Erase`; an
object never activated needs no stop. Shutdown and initialization-failure
disposal must preserve, and ordinary stop, replacement and updates do not imply
erasure. Erase owned state first inside `dispose`, then release instance
resources. Failure/cancellation may leave partially erased state; the retained
owner is disposed again with the same reason and intent, so erasure must be
idempotent. Completed disposal is acknowledged without repeating the hook.

## Bootstrap ports and provider components

Bootstrap data moves over graph edges. `FactoryMetadata::bootstrap_ports()`
derives the bootstrap ports from a factory's role and capabilities, and
`FactoryMetadata::descriptor()` appends them to the declared data ports:

| Factory | Bootstrap ports |
|---|---|
| Source | optional `bootstrap` input from one provider; `snapshot` output to subscribers |
| Continuous model with `Capabilities::provider_bootstrap()` | optional `bootstrap` input |

Plugins must not declare bootstrap ports themselves; validation rejects them.
A component instance may describe itself with or without the derived bootstrap
ports, and the Host always exposes the full descriptor.

A source relays bootstrap sessions. When a subscriber sends a
`ControlNotification::BootstrapRequest`, the source forwards the request to its
connected provider, relays records and state markers back to the requesting
subscriber only, and adds its handover boundary to the completion. Without a
connected provider it completes an empty session with its handover boundary.

A plugin publishes provider components through the bootstrap extension
(`BootstrapFactory`). The Host registers each one as a graph factory with the
`BootstrapProvider` role. A provider node has one `snapshot` output and no live
ports; it serves one provider instance per session for the subscriber named in
the request. Provider nodes accept a `source_progress` dependency for durable
bootstrap. The node's description is the bootstrap factory's pure `describe` answer
(completion, pairing protocol, element namespace, identity), forwarded
unchanged, and the node claims nothing; the graph checks the provider's edge against the subscriber's
bootstrap input and the source's declared coordination and identities when it
binds. An unpaired factory implements `BootstrapFactory` (`metadata`,
`describe`, `create`); a source-paired factory is a `PairedBootstrapFactory`
(`BootstrapFactoryMetadata::pairing`), so neither has the other's
constructor, and a definition takes both as `BootstrapFactoryEntry` values
(`vec![Arc::new(Snapshot).into(), PairedBootstrapFactory::new(kind,
protocol).into()]`). Paired providers reach the coordinator their connected
source creates; there is no coordinator dependency to declare, and they never read
the source's configuration. Every session carries the requesting query's
labels and, for a provider serving a source's namespace, the served source
and stream from the graph relation (`BootstrapSession`). A provider serves
only the subscriber it was created for: the SDK and the Host check the
subscriber's scope, so providers implement no check of their own. A
bootstrap factory's schema is checked when the plugin is defined, as other
roles' are (every field described, lowerCamelCase keys), and its descriptions
are published to hosts (`BootstrapFactoryMetadata::details`). A provider whose
snapshot runs on a `SnapshotWorker` stops it with `SnapshotWorker::stop`,
which returns only a failure of stopping, never the run's own. See the
[bootstrap provider standard](../bootstrap-providers/STANDARD.md).

A subscriber bootstraps either from its inputs' `snapshot` outputs or from one
local provider connected directly to its `bootstrap` input. With a local
provider it never asks its inputs.

## Quiescent provider-driven continuous model initialization

A continuous model can declare `Capabilities::quiescent_bootstrap = Some(input_port)`.
Its `PluginContinuousModel::bootstrap_input()` returns
`BootstrapInput::Quiescent(handler)`, a `PluginBootstrapInput` whose
`bootstrap_status`, `bootstrap` and `bootstrap_completed` are all required; the
input port comes from the declaration. A continuous model declaring no bootstrap
returns `None`, and the exporter refuses a construction whose handler differs
from the declaration.
The profile is explicitly non-indexed and non-transaction-participant; it does
not claim durable or coordinated bootstrap.

`bootstrap_optional` lets a quiescent or bounded continuous model use `bootstrap_status()` to
declare whether its configuration requests a provider. The Host checks that
choice before activation. Without a connected bootstrap edge it completes the
initialization barrier without loading records.

`start()` prepares private initialization state. The Host SDK then requests a
bootstrap session over the continuous model's connected `bootstrap` input edges:
prepare, stream snapshot envelopes, complete the snapshot and await provider
stop. Each envelope reaches `PluginBootstrapInput::bootstrap(InputEnvelope)`.
Only after that succeeds does `bootstrap_completed(completion)` publish initialized
state. The exporter blocks ordinary data operations and output reads until
completion; initialization callbacks do not emit live result batches.

The `BOOTSTRAP_INPUT` and `BOOTSTRAP_COMPLETE` operations use the existing
component vtable and bounded envelope transport. They are admitted only for the
declared capability. Base C table layouts remain unchanged; a host that does
not recognize the capability rejects its metadata rather than ignoring it.

Provider scope must match the constructing component. This profile rejects
progress-bound providers, non-ready preparation, watermarks and durable
completion state. It supplies no `BootstrapState` persistence service and
does not invent positions from row ordinals. Writers must remain quiescent
through startup. Source-paired/coordinated providers use the separate
`durable_bootstrap` binding described below.

Provider cleanup precedes continuous model cleanup on failure/stop. The Host retains
accepted provider cleanup across waiter cancellation and reports cleanup errors;
dropping an owner is not proof of completed asynchronous cleanup.

### Bounded (volatile) continuous model initialization

Declare `bounded_bootstrap = Some(input_port)` and return
`BootstrapInput::Bounded`, implementing `PluginBootstrapInput<BoundedBootstrapCuts>`.
Use `with_upstream_initial_state` in the pure description to declare the
configuration's initialization policy. The Host streams the actual records
before calling completion, just as for quiescent initialization. A graph
session requests a fresh snapshot, never retained replay or a persistent
handover. The typed completion accepts only quiescent completion or validated
output cuts; a source-driver position, opaque state or ambiguous cut is not
an output cursor.

Start with empty state and discard old cuts on every activation. Install the
cuts before making the completed snapshot readable. On the declared data
input, call `cuts.covers(&input.envelope)?` **before** transforming the live
envelope: a covered envelope emits nothing and advances no output position.
The immutable cuts compare the immediate producer's full identity and logical
sequence; a mismatch on a cut stream fails closed. They do not deduplicate
post-cut delivery. A component with this profile has no recoverable progress
or replay promise. A downstream query that rebuilds can consume its volatile
snapshot; a subscriber requiring persistent upstream replay cannot.

## Optional activation credentials

Factories declare `HostServices::activation_credentials` and return an
`ActivationCredentialEndpoint` from `Factory::activation_credentials()`; its pure
`activation_credential_context(&CreateRequest) -> Result<ActivationCredentialContext>`
returns the configured `hostname` and `port`, performs no I/O, and
receives `activation_credentials_bound=true`. It must not require literal
authentication when that marker is set. Make literal auth fields optional in
the metadata schema and enforce their conditional requirements in construction.

`CreateRequest::activation_credentials_bound` is a local, serde-skipped SDK
annotation. The separately negotiated versioned creation envelope sets it for
existing factory callbacks, including progress and coordinated-source creation.
Ordinary Rust request literals set it to `false`; the base request encoding,
base ABI 0.1.0 layouts, and wire version 1 remain unchanged.

A bound instance receives the resolved credentials in `PluginComponent::start`,
through `StartContext::credentials()` or `take_credentials()`. Credentialed
startup is therefore part of the normal START operation, with the same
ownership, busy/role gates, panic containment, progress activation, schema
generation and retained STOP cleanup as any other start.
The credentials are the identity-provider role's `Credentials`:
`UsernamePassword`, `Token` (with an optional `expires_at_ms`) or `Certificate`
(`cert_pem`, `key_pem`, optional `username`). `try_into_auth_pair` returns a
username and secret and fails with `UnsupportedCredentials` for a certificate,
so a component without certificate support refuses it at START. Credential
fields are bounded to 64 KiB and Debug redacts every field. Bound startup
failures are sanitized at the ABI boundary; only an `UnsupportedCredentials`
reason, which carries no credential material, survives.

An erasing Dispose of a bound instance receives credentials too
(`DisposeContext::credentials`/`take_credentials`), resolved anew by the Host
for that attempt. Erasure may have to reach the external system, for example to
drop a replication slot, when the object was reconstructed after a process
restart and never started; use these credentials there instead of retaining a
previous activation's. A preserving Dispose carries none.

Keep acquired credentials transient. Do not modify `configuration()`, captured
configuration, source identity or the constructor recipe, and do not fall back
to literals after a provider failure. An unbound instance's `StartContext`
carries no credentials; it starts from its literal configuration. Authentication
is not a processing RPC. The SDK cannot make a connector's detached startup
tasks safe: connector startup must remain cancellation-safe under the existing
operation-ownership contract.

## Configuration descriptions

The `configuration` table publishes field descriptions, defaults, integer
limits and allowed values beside the metadata. A malformed table is an error,
including during metadata-only discovery.

Declare a component's configuration once, as a `config::Schema` of
`config::Field`s, returned by `Factory::configuration()` and passed to the
`FactoryMetadata` constructor. The SDK publishes its two projections: the
field/type contract in the metadata (`config::PublishedSchema`, what hosts
enforce) and the descriptions (`config::PublishedDetails`). Building a schema
never fails; `PluginDefinition::new` checks it (`Schema::validate`) and refuses
duplicate or non-identifier keys, undescribed fields, incompatible limits,
invalid defaults and a metadata configuration that differs from
`configuration()`. A constraint built at run time uses `Field::try_constraint`,
whose failure is reported the same way.
Reuse the typed configuration's default functions and limit constants instead of
maintaining another set of values. Descriptions must never publish literal secret
defaults.

The SDK and host validate advertised limits and allowed values before constructing
a component. Constructors still apply defaults and check relationships between
fields, paths and resources. The descriptions do not replace those checks or imply
that arbitrary JSON Schema validation is implemented.

### Nested settings, conditional requirements and form hints

Object and array fields may declare their structure, at any depth:
`Field::object(name, required, description, Schema)` (or
`.members(schema)`) declares an object's members, and
`Field::array(name, required, description, Field::item(type, description))`
(or `.items(item)`) its items. The structure is part of the base metadata
(`PublishedField::properties` and `PublishedField::items`), so the host checks nested
types, required members and unknown members even without the description
extension; nested descriptions, defaults, limits and allowed values are in
`PublishedFieldDetails::fields` and `items`. Every nested member must be described,
and every key at every level is lowerCamelCase.

`Schema::with_conditions(fields, conditions)` adds conditional
requirements (`config::Condition`): while a field is set (to one of `values`, when
listed), the fields in `require` must be set too. They are checked by the SDK and
the host and published as `if`/`then` entries in the JSON Schema `allOf`.

Form hints (`config::Ui`: `group`, `order`, `widget`, `placeholder`, `help`,
`collapsed`, `visible_when`, set with `.group(..)`, `.order(..)`, `.widget(..)`
and so on) are published as the `x-ui:*` extensions Drasi configuration forms
read. They never change which values are accepted.

### Settings the graph fills in

A setting that only repeats what the graph already says (an output stream,
the component's own ID, whether it bootstraps) is declared
`.derived(DerivedSetting::...)`, with the closed set
`drasi_contracts::definition::DerivedSetting`. DrasiLib fills it in from the
graph, so a graph definition never writes it; the published JSON Schema carries
the marker as `x-drasi-derived`. `PublishedField::derived_setting()` reads it,
including from a constraint that carries it, as `output_aliases()` does for a
reaction's input labels (`inputLabels`). A position that names another
component of the graph is built with `output_aliases()`, `query_inputs()`,
`snapshot_inputs()` or `component_reference()` (`x-drasi-ref: component`); one
that holds
the namespace of a producer's records uses `namespace_reference()`
(`x-drasi-ref: namespace`). `nested_steps()` and `nested_definition()` mark
positions holding step entries or another instance's whole definition
(`x-drasi-nested`). The stateful continuous model runtime's `bootstrap`, `volatile`
and `publication` settings are derived. A store plugin marks the string setting
that holds its location with `.location()` (`x-drasi-location`): DrasiLib fills
it with a private directory for a `temporary` store, where an author never
writes it.

### References, secrets and environment defaults

The host resolves references in configuration before the plugin sees it; the
plugin always receives literal JSON. A `ConfigurationValue` is a literal, a
reference (`{"Reference": {"resource", "key", "secret"}}`), a reference with a
default for an unset key (`{"Fallback": {"resource", "key", "default"}}`), or an
object or array whose members are any of these (`{"Object": {...}}`,
`{"Array": [...]}`), so references may appear at any depth. A string resolved for
an integer, number or boolean position is converted to that type.

A field declared `.secret()`, at any depth, accepts only a secret reference
(`secret: true`, resolved by a secret-store resource) or an environment
reference: a literal, a parameter or a reference with a default is refused when
the definition is validated, before anything is resolved. Secret fields never publish defaults.
`ConfigurationReferences` in the Host SDK converts plain JSON with the familiar
shorthand into these values: `"${NAME}"`, `"${NAME:-default}"`,
`{"kind": "EnvironmentVariable", "name", "default"?}` and
`{"kind": "Secret", "name"}`. Resolved secrets are passed to the plugin at
construction only; `PluginComponent::configuration` must still return every
field, including secret ones, because it is what reconstruction uses, and secret
values must never be logged.

`PluginComponentFactory::configuration_schema()` produces the shared JSON Schema used by
Server's kind-schema API, version-qualified `configurationSchemas` metadata and
OpenAPI definitions. A factory without the extension retains its original
field/type schema and reports that detailed descriptions are unavailable.
The independent network components describe their actual supported choices:
gRPC reaction `maxBatchSize`
is bounded to `1..=65536`. Optional capabilities are negotiated separately;
configuration descriptions alone do not enable them.

## Presentation and build information

The optional `info-v1` entry point (`drasi_plugin_info`) publishes a
bounded JSON `PluginInfo`: an optional plugin `Presentation` (display name,
description, icon name/URL/data URI), presentations of declared component,
bootstrap or provider factories, and `BuildInfo` (SDK and `drasi-core-types`
versions, git commit, RFC 3339 UTC build time). It never affects construction or
compatibility.

```rust,ignore
PluginDefinition::new(PLUGIN_ID, VERSION, factories, schemas)?
    .with_presentation(Presentation::new().with_display_name("PostgreSQL").with_icon("postgres"))?
    .with_factory_presentation("drasi.source/postgres-changes", Presentation::new().with_description("..."))?
```

`with_factory_presentation` selects a factory by unambiguous implementation name or
identity, so declare the factory first; text is length-bounded and free of control
characters. The SDK build embeds the placeholders `dev`/`dev-build` unless built in
the release profile or with `DRASI_EMBED_GIT_SHA`/`DRASI_EMBED_BUILD_TIMESTAMP`
set; `with_build_info` overrides them. The Host reads the extension for linked and
loaded plugins (`PluginLibrary::info`, `presentation`, `factory_presentation`,
`build_info`) and during metadata-only scans (`scan_plugin_metadata`,
`read_plugin_metadata`). A library without it loads without presentation or build
information; a malformed one, or one naming an undeclared factory, is refused.

## Read-only source data schemas

`PluginSource::source_schema_reader()` may return an independent
`SourceSchemaReader` over the source's actual catalog or bounded worker. Obtaining
the reader is configuration-only; it must not perform I/O or acquire the mutable
source processing lock. Reads must remain possible while `next()` is pending.
This is data-schema discovery, not the factory's configuration schema.

The `source_schema` table carries a bounded MessagePack
`Option<SourceSchema>`.
The SDK permits one schema read per source at a time, limits replies to 1 MiB
and reads to 30 seconds, and rejects results from stopped or replaced
activations. Cancellation releases the read slot. Actual failures remain errors;
older libraries without the extension simply have no schema reader.
This interface exposes no SQL execution, database query or transaction methods.

## Re-read check for returning subscribers

A source that declares `ComponentDescription::rereads` re-reads its live stream
when its port view's `reread_generation` increases. It also declares
`Capabilities::reread_check` and returns a `SourceRereadCheck` from
`PluginSource::reread_check()` (present exactly when declared; obtaining it
performs no I/O). When a subscriber returns behind the source and no paired
provider answers its catch-up from history, the Host's bootstrap relay calls
`can_reread(after)` through the independent `REREAD_CHECK` operation, while
`next()` may be pending. `after` is the subscriber's saved `SourceCatchUp`
(source, logical sequence, position). `true` lets the graph pin the view back
for the re-read; `false` fails that subscriber's catch-up with
`CatchUpFailure::PositionUnavailable`, so only it resets (AutoReset) or fails
(Strict) at its start. The check runs only while the source is started.

## Optional per-output snapshot, replay, follow and query readers

`PluginComponent::output_readers()` returns the component's `OutputReaders`: a
`SnapshotProvider`, `ReplayProvider`, `SnapshotFollowProvider` and/or
`QueryViewProvider` for each
declared **output** port, registered independently (neither implies another, and
none implies persistence). The default registers nothing. Obtaining them is
configuration-only, performs no I/O and takes no processing lock; every provider
reads its own state, so a read is independent of a pending `next()`/`transform()`.

Capability is exactly the registration. Factory metadata lists the ports in
`Capabilities::output_snapshots`, `output_replays`, `output_follows` and
`output_queries`; at
construction the SDK rejects any mismatch with the actual registrations, an
undeclared, duplicate or non-output port, and a registered provider the metadata
does not list. Flags alone cannot create a provider or a no-op substitute. A library
reaches them through the `output_reads` table for snapshots/replay
and query reads, and the `output_follow` table for follows.

Query readers provide immutable `QueryDescription` metadata at construction and
coherent query snapshot/head/replay reads with their output generation. A query
view captures the actual producer cursor, canonical rows and retained history in
one observation; it is not assembled from independent snapshot and replay calls. The
description uses the shared execution settings and semantic configuration hash.
The Host can attach ordinary library query read APIs to this capability without
running an evaluator or keeping a second result projection. It is descriptive
query semantics over an output, not a Query execution role. Base C table layouts
are unchanged; old hosts reject an unknown `output_queries` declaration.
Query-read history uses logical query sequences, including its normalized
transport sequence, and retains matching query scope, configuration and reset
generation. The Host validates those fields as well as the actual producer epoch.

`query_observations` additionally negotiates metadata-only canonical row/outbox
counts for a single query output on a continuous model. A cold observation initializes
the Host's existing gauges; successful query-output replies include updated
metadata. No-op and replay processing cannot fabricate logical sequence advances.
This capability is validated against the actual query provider, not inferred from
its descriptive Query label.

`query_recovery_views` requires those observations and an actual recovery-view
implementation. It adds recovery observation/view operations using the same
bounded query-view pages. `QueryViewProvider::recovery_reader()` supplies the
read-only `QueryRecoveryReader` contract to recovery subscribers. Recovery heads
contain no rows; full views capture canonical rows and history together.

Query results leave the graph only through reactions; there is no
graph-owned result catalogue or results outlet to bind a query to.

Records and envelopes use the existing codecs: snapshot records keep their
schema-encoded payload, replayed envelopes are binary computation envelopes with
their logical `GraphProducerProgress` (transport sequences are separate), and a
cursor is the producer epoch plus committed logical sequence. Typed provider
results (`NotReady`, `Gap`, `EpochChanged`, `Retired`, `Absent`, `Invalid`,
`LeaseExpired`) cross as data; they are never converted to an empty snapshot or
replay. The Host opens an owned transfer, captures one provider observation, and
pulls bounded pages until the advertised record/envelope counts are complete.
Snapshot rows, replay and combined query views have no transport-wide count or
byte cap. Pages target 1 MiB, contain at most 1,024 items and must fit 16 MiB;
an individually oversized record/envelope is an explicit `OutputReadLimit`,
never truncation. Single-message requests remain bounded to 16,384 snapshot
records or 1,024 replay envelopes, but ordinary Host reads use transfers.
At most 16 in-flight reads, 16 transfers and 16 follow leases are active per
component; excess requests report BUSY/`NotReady`.

The plugin holds the shared immutable observation, not a fresh snapshot for each
page. The Host validates metadata, schema, cursor, page order, duplicate record
identities and final counts while assembling the caller's response. Query views
must retain one common snapshot/history head. The follow extension pages its
initial snapshot before admitting live reads, using the same captured
snapshot/tail cut and page implementation.

Ordinary reads are served only while the component is started (`NotReady` otherwise).
Negotiated recovery reads may also use positively retained query state after
plugin STOP and Host cleanup both succeed. A failed publication, incomplete
initialization, cancelled cleanup or retired owner does not become an empty
successful view. Activation, updates, disposal and resource deletion fence that retained access again.
Stop, restart, replacement and release fence every read and **close every follow
lease synchronously**, and release all captured transfer state, even if the Host still holds
the handle; an in-flight read or lease never serves a later activation or a successor.
Dropping a read future releases its transfer and cancels provider work, including
an unpolled opening operation. A follow `next()` is a separate
cancellable operation per call that carries the last item the holder observed: the
producer retains one delivered-but-unacknowledged item per lease and resends it,
so cancellation racing completion cannot lose an item. Lag (`Gap`) and expiry
(`LeaseExpired`) are distinct and sticky.

Streaming a captured observation does not implement a generic live-follow
coordinator or crash-durable handover; snapshot plus follow
detects epoch change, lag and expiry within the lease's bounds only.

## Read-only output snapshots

A reaction or continuous model factory declares `HostServices::output_snapshot_reads`; the
host supplies an optional `HostOutputSnapshots` capability in
`ServiceBindings::output_snapshots`, limited to an explicit
allow-list of output endpoints (component and port) of sources, continuous models or
queries. The plugin cannot register outputs, obtain graph ownership or mutate
state through this capability.

`snapshot(&OutputEndpoint, &Schema)` returns a `HostOutputSnapshot`: the
output's `OutputCursor` (producer epoch and logical sequence), its dataset and a
bounded-operation stream of validated full-image `Record`s in the caller's
schema. The host captures the snapshot through the graph's output catalogue; each
subsequent read returns one record, so the transport's per-call byte bound
applies and no whole-table buffer crosses the ABI. A typed `OutputReadError`
(`Absent` capability, `UnknownOutput`, `NotReady`, `Retired`) is returned as the
error rather than an empty snapshot. Admission limits and readiness timeouts are
host-owned. Dropping the stream releases its reader, and component stop revokes
pending reads. Errors remain errors, including after streaming has begun.

The SSE reaction uses this interface. The Host resource is a
`PluginOutputSnapshotsResource`, an immutable allow-list and limits policy bound
as the factory's `output_snapshots` dependency. The factory combines it
with the graph's actual output catalogue when it creates the binding. Snapshot
callbacks enter the owning host runtime while being polled; no Tokio handle,
catalogue or graph control crosses the ABI. This read service is distinct from
incoming recovery snapshot envelopes and does not provide an atomic
snapshot/live subscription.

This is not the full bootstrap-subscriber protocol, and the read service does not
itself retain the live suffix or order component activation.

## Declared input bindings

A reaction or continuous model that needs to know where its data comes from sets
`Capabilities::binds_inputs`. The host then fills `CreateRequest::inputs` with
one `InputBinding { input_port, output: OutputEndpoint { component, port },
stream }` per validated, declared incoming edge, ordered by input port and
producer. The host holds creation until every incoming output has a declared
stream, and reconstructs the component with new bindings when an incoming edge
or stream changes, so a component never serves stale ones. A component that
does not opt in receives no inputs at construction, and supplying inputs to one
is an error. Every factory's update planner receives the bindings before and
after in its `UpdateRequest`, so that it sees a change of the inputs: a
component that keeps state built from its inputs plans its rebuild from the
new ones (`update_planning::inputs_changed`). A
component must never infer its producer from payloads or stream spelling; a
reaction needing several outputs per producer names them by alias (see the
`ReactionOutputs::from_inputs` helper in `drasi-contracts`). Programmatic
construction outside a graph passes the bindings to
`PluginComponentFactory::create_component_with_inputs`.

Alternatively, a reaction or continuous model can set
`Capabilities::input_binding_updates`, implement `PluginInputBindings::bind_inputs`
and return the handler from `PluginComponent::input_bindings()`. The graph
calls the hook before start and before processing with the current validated
bindings, including after a live rebind. It can repeat an unchanged set; the
implementation must tolerate repetition and cancellation. The hook runs
serially with the component's mutable operations, and a failure prevents that
operation from proceeding. This capability does not itself request bindings
during factory construction or force reconstruction. A factory that opts into
both capabilities still receives construction-time bindings and is
reconstructed when those bindings change. Transaction-sequence steps do not
have graph input bindings and cannot use this update capability.

## Position policy

When replayed events require source-defined ordering, implement
`PluginComponent::input_position_policy() -> Option<Arc<InputPositionPolicy>>`.
Construct one immutable policy and return clones of that same Arc. The SDK
captures it separately from mutable processing state and exports an opaque,
producer-retained comparator through the optional `position_policy` extension;
no service declaration or binding is needed. The declared `SourceProgressKey`
identifies the subscriber checkpoint to compare; `is_after(event, handled)`
interprets opaque positions, including partitioned positions, without I/O. Each
position is bounded to `MAX_SOURCE_POSITION_BYTES` (65,536 bytes). Errors remain
errors, and comparator panics quarantine the instance and wake pending
operations. The policy must stay the same Arc through activation; absence is
valid when logical replay identity is already stable. The Host graph owns policy
installation/revocation: it binds the policy into each subscriber's input
progress when that subscriber's edge binds, and its volatile edges use it to
drop changes a subscriber already received, for example during a re-read.

## Scheduling and ownership

Bootstrap preparation may return `RefreshVolatile` or `ResetRequired`. Until a
snapshot has started, the query may reset its state and call `prepare` again on
that same provider. A `Ready` result seals preparation until successful stop;
snapshot startup remains single-use. Failed or cancelled preparation, snapshot
work or cleanup still requires successful stop before reuse.

The host owns initialization, activation, processing, stop, disposal and cancellation. Each operation is a
producer-owned opaque handle with cooperative, nonblocking poll, retained wake
callbacks, cancellation and release. Mutable data/lifecycle calls cannot overlap.
Cancellation drops the future immediately; it does **not** promise rollback of
already performed state changes or external effects. Failed, panicked, cancelled
and invalid operations return structured failures, not empty successful output.

The Host retains the original plugin `Failure` as the cause of a classified
`ComponentOperationError`. Only `FAILED` with its retryable flag is retryable;
`PANICKED`, `PROTOCOL`, `CANCELLED`, `CLOSED` and unknown status codes remain
terminal even if that flag is set.

A reaction classifies a failed delivery by carrying a `DeliveryFailure`
(transient, optionally with a retry-after delay, or permanent) in the error
`handle` returns; `Failure` serializes its class as `delivery` and the Host
restores the typed `DeliveryFailure`. The graph retries a transient (or
unclassified) failure in place with bounded backoff and applies the reaction's
declared `onPermanentFailure` to a permanent one; see
`reactions/STANDARD.md`. Subscribers use the same
classification: the `DeliveryRunner` makes one attempt per delivery and never
retries by itself.

Plugins write diagnostics and operator output with the `log` facade
(re-exported as `drasi_plugin_sdk::log`). `export_plugin!`
exports `drasi_plugin_logging`; the Host calls it right after
loading the library, and the SDK's `diagnostics` module installs a logger that
forwards each record to the Host's logger at the Host's level at load. The
install returns the library's `PluginLogger` table, whose `set_max_level`
changes that level later; `drasi_host_sdk::plugins::set_max_log_level`
sets the Host's own `log` level and every loaded library's. Statically linked
plugins share the Host's facade directly and follow its `log::set_max_level`.

The SDK retains a per-instance panic quarantine across data, control and
lifecycle operations. A detected panic during polling, operation destruction or
configuration capture wakes pending operations and prevents further normal work.
Stop and disposal remain available for cleanup, but do not make the damaged instance
restartable; reconstruction creates a fresh instance. The Host preserves
`PANICKED` as a library-owned `ComponentPanic` cause so graph supervision can
distinguish damage from an ordinary terminal error. Task cancellation alone is
not classified as a panic.

A panic inside an owned worker is different: it unwinds only that task, not an
operation of the instance. Register workers with
`contracts::workers::spawn_owned_component_worker` (or
`spawn_owned_scoped_worker` and their blocking variants) from inside a
component operation (`start`, `handle`, ...), or from a worker registered that
way. Each such worker reports its panic to the instance when it happens, and
joining it still returns the panic. The SDK records the first worker failure of
the activation; the Host waits on it through the independent `WORKER_FAILURE`
operation while the graph processes the component, so the node fails promptly
as a retryable `Processing` failure and withdraws its readiness even when no
operation is in flight (an idle reaction). The instance is not quarantined: Retry,
or Stop then Start, begins a new activation without that failure. A component's
`stop` therefore treats a panicked worker's `WorkerCleanupError::Join` as
already reported rather than as a Stop failure. Workers spawned with plain
`tokio::spawn` are not observed.

Returned terminal errors retain the graph node and its diagnostics. Unrelated
branches and host management continue. Rejected custom control messages do not
close the inbox. Graceful graph stop waits for an admitted data operation,
continuations and delivery confirmation before stop; a boundary timeout reports
failure without abandoning that work. Explicit graph cancellation remains force
cancellation with the rollback limitations above. These policies do not add a
process-isolation or comprehensive host panic-containment guarantee.

The SDK gives each plugin definition its own explicitly owned, process-lifetime
multi-thread Tokio I/O runtime, both in a loaded library and when several plugins
are linked statically into one process; exports of the same plugin id and worker
count share one. It enters that runtime while the host polls the plugin's futures
so timer/socket drivers work without borrowing the host's Tokio internals. The
runtime has one worker thread unless `PluginDefinition::with_io_workers` requests
more (at most `io_runtime::MAX_IO_WORKERS`); `DRASI_PLUGIN_WORKERS_<PLUGIN>` (the
plugin id upper-cased, other characters than ASCII letters and digits as `_`)
and then `DRASI_PLUGIN_WORKERS` override the request when the plugin is
exported. An invalid or out-of-range value is ignored with a warning; see the
`io_runtime` module. It never spawns graph execution
or processing futures. If a component starts auxiliary I/O workers, it must own
their cancellation/join lifetime and implement stop/pause accordingly. Transaction
participants must not start workers. Host and plugin task-locals never cross the ABI.

All buffer/handle frees run in their producer. Rust `Future`, trait-object, `Arc`,
`Bytes`, allocator and runtime representations never cross the C boundary.
`OperationFuture` returns a local `ReceivedBytes` owner: it borrows the producer's
immutable allocation for decoding and calls its release function exactly once on
drop, including decode failure and unwinding. The allocation remains valid even
after the completed operation is released and can be released on another thread.
Decoded envelopes own their data; borrowed wire views never escape that owner.
Input admitted through `begin` is still copied because its one-call
`BorrowedBytes` lifetime cannot cover deferred asynchronous processing.
Wake/control/state callback contexts use producer-side retain/release functions.
Retained callbacks remain valid after operation cancellation or component release,
and revoked capabilities reject further calls. Exported functions and future polls
contain unwinding panics; as with all native code, `panic=abort` terminates the process.

Libraries and their I/O runtime are **pinned for process lifetime**. There is no
hot-unload promise. Plugins are trusted in-process code, not a sandbox.

## Envelopes and schemas

Metadata and configuration are UTF-8 JSON. Wire version 1 uses named
MessagePack records and bulk MessagePack binary buffers, not JSON envelopes or
per-byte integer arrays. Its binary envelope format is 3.
`BinaryEnvelopeCodec` encodes the full schema descriptor, typed images, sequence,
stream, source position, optional event-local control, context identity,
annotations and lineage. Component identities are UUIDs, not names. The separate
persisted JSON `EnvelopeCodec` also uses format 3. Both reject other formats.
Transaction-transform inputs/outputs are directly
encoded binary envelopes. Transaction derivation and record-validation RPCs also
use bulk binary buffers.

Encoding borrows immutable record/context data instead of cloning payloads into
temporary storage frames. Decoding borrows strings and opaque byte fields from the
received frame, then constructs validated, fully owned computation objects.
Exact descriptor equality, not fingerprints alone, selects a schema. Host-side
decoding still calls the producer's executable record validator through the C
table; no permissive opaque-record validator or local replacement is substituted.

Every port's schema must be supplied to `PluginDefinition::new`, including standard
graph-change/query-row schemas when used. No data is delivered to undeclared ports
or decoded under mismatched schemas. Metadata is limited to 1 MiB and operation
messages/envelopes to 64 MiB; exceeding limits is an error, including during
encoding rather than after allocating an oversized message. Framing rejects
truncation, trailing values, impossible declared lengths and excessive nesting
before deserialization can reserve collections from untrusted lengths.

The binary envelope is a named map with `format: 1`, `id`, `change_set`, `schema`,
`operations`, `system`, `lineage`, `context_identity` and `annotations`.
Identities contain `namespace` and binary `value`; schemas contain `id`, `version`,
`encoding` and binary `definition`. Operations retain the `Add`, `Update` and
`Delete` variants and their ordinals. Record image kinds are `0` full, `1` patch,
and `2` partial. System and lineage metadata contain `stream`, `sequence`,
`timestamp`, `source_position` and optional event-local `control`, whose fields are
`kind` and binary `payload`. Timestamps retain their RFC3339 representation and full precision.
Lineage and annotations are transmitted newest first; decoding restores their
original semantics, including duplicate annotation keys. Unknown fields, tags,
versions, schemas and invalid record/change-set contracts fail explicitly.

## Optional per-port format selection

`FactoryMetadata::ports` are a factory's default descriptors. A factory that
genuinely implements more schemas on a port lists them in
`Capabilities::port_formats` (`PortFormatAlternative { port, schema }`); every
alternative must also be in `PluginDefinition::new`'s schemas with its executable
validator, and the factory must declare the optional object field
`Field::port_formats()` (`ports`). Empty lists are omitted from the
manifest. Configuration then selects at most one format per existing port:

```json
{ "ports": { "out": { "format": "vendor.columnar-batch-v1" } } }
```

Names are `<schema id>-v<version>`. The default format may be named explicitly.
Selection is pure and uses no I/O: unknown ports or formats and malformed `ports`
values are errors, never defaults, and no codec or converter is created. Other
ports keep their descriptors. Use `FactoryMetadata::for_configuration` (or
`descriptor_for`) in `create` so the component's descriptor matches the
selection; the SDK rejects a component whose descriptor differs from the
resolved one. A factory opts in by declaring alternatives or by declaring `ports`
as an optional object field (`Field::port_formats()`); once opted in,
any invalid selection is an error, and with no alternatives only each port's own
format is accepted. A factory that does neither keeps `ports` as an ordinary
plugin field. Changing a persisted port's format is a stopped reconfiguration;
journals are not reinterpreted.

`Capabilities::primary_ports` (`PortPrimaries`) optionally designates one primary
input and one primary output by port id for shorthand endpoints.
`FactoryMetadata::validate` requires each to name an existing port of that
direction. `FactoryMetadata::resolve_endpoint_port(direction, explicit)` resolves
an explicit port, else the primary, else a direction's only port; several ports
without a primary are an error, never a guess. Format selection does not change
port ids, so a primary is preserved.

## Control

Use the supplied `ControlSender` for ready/not-ready and neighbor notifications.
For inbound messages, opt into `capabilities.control` and supply a
`PluginControlHandler`. Its calls are polled independently of mutable data calls;
control never waits for a data pipe's capacity. Host attachment/generation and
neighbor checks remain authoritative. Queue-full, stale and closed sends fail.

An in-process graph `ControlHandler` or `ComponentControl` is not transportable:
the SDK explicitly rejects those handlers instead of sending their Rust objects
across FFI. Asynchronous readiness requires both `capabilities.readiness` and the
control interface. The component must report the same readiness requirement.

## Optional transaction participants

`TransactionalComponent: PluginContinuousModel` is explicit opt-in, not a capability flag
that upgrades an arbitrary continuous model. Return `Component::Transactional`, declare
exactly one input/output, and set `capabilities.transactional`. Implement:

```rust,ignore
async fn transform_in_transaction(
    &self,
    input: ChangeEnvelope,
    context: &HostTransactionContext<'_>,
) -> anyhow::Result<ChangeEnvelope>;
```

The non-cloneable context exposes `step_id()` and asynchronous `get`, `put`,
`remove`, `get_element`, `put_element`, `remove_element` and `derive`. It contains
no commit method. All mutable business state belongs in this context, not on
`self`; external effects, workers, independent control, wakeups and continuations
are forbidden. The existing host `TransactionModel` owns the transaction,
isolation, recovery, outbox and commit.

The host keeps only a revocable RPC mailbox in the retained C context, never an
erased or `'static`-extended Rust `TransactionContext`. It polls storage requests
inside the original step borrow. Cancellation/completion closes the mailbox, and
late requests fail without accessing transaction storage. Ignored failed/cancelled
or outstanding requests prevent a participant from reporting successful completion.

The same participant also works when the host container uses `SharedStorageGroup`
and shared QoS outputs. Its state, the container's input progress/retained output
and the selected journal appends then commit together. The host reserves pipe
capacity before invoking the participant. No new ABI interface or storage handle
crosses the boundary: ABI 0.1 transaction participants use their existing
revocable mailbox. This does not give standalone continuous models output
tracking, make separate stores atomic, or deduplicate external effects.

## Stateful continuous models

`continuous_model::StatefulContinuousModel` is the component for any
continuous model that maintains state, a Continuous Query included. It implements
lifecycle, durable output, durable bootstrap, recovery, rebuild, continuations,
scheduling and the output readers over host-owned indexed processing; the
plugin supplies only a `continuous_model::ContinuousModelLogic`. See the
[continuous model guide](../continuous-models/STANDARD.md#stateful-continuous-models).

## Optional host-owned indexed processing

An ordinary continuous model may declare `capabilities.indexed_processing` and
receive `HostProcessing` in `ServiceBindings::processing`, always bound when
declared. The
graph must bind a host `PluginProcessingResource::new(provider)` as its
`processing` dependency. The Host adds `indexedState` of this slot to the
kind's lists and to declarations with it bound; plugin authors do not state
this storage requirement by hand. A program that creates the handle itself
must carry the store's claims:

```rust,ignore
let resource = ResourceHandle::new(
    ResourcePurpose::State,
    Arc::new(PluginProcessingResource::new(provider.clone())),
)
.with_claims(drasi_lib::graph::state_store_claims(provider.as_ref()));
```

The handle's purpose (`State`, data kept in a store) differs from a store
resource's purpose (`StateStore`) and from its resource role
(`ResourceRole::StateStore`). The [slot mapping](../../docs/reference/capabilities.md#state-store-services-and-slot-requirements)
also covers `keyValueState` for state, source/input progress and delivery.
For committed-progress components, the factory prepares the actual provider
before the graph captures its recovery contract, without activating
processing. Direct constructors may call `prepare_processing()` explicitly.
Other indexed components open their provider at start. The
plugin calls `HostProcessing::run` with async work. Its
`HostProcessingContext` currently supports element get/set/delete and slot
lookup, join configuration, archive point reads, element/archive clearing, and
future-queue operations. Each context is revoked at the end of that operation.
Join configuration is not transactional: a failed operation that attempted it
fences the owner and requires reconstruction.

The context also exposes atomic state information, committed checkpoint and
result-sequence reads, staged checkpoint/result-sequence writes, bounded outbox
reads/appends, and live-result page reads/mutations. These operations reject a
bundle whose checkpoint, outbox, live-results writer and indexes do not
participate in the owner's actual atomic
result domain. Reported checkpoint persistence and storage durability come from
that bundle; a backend name is not evidence. Outbox, live-result and
result-sequence methods are bound to the host component, not a plugin-supplied
query ID. Page requests
are limited to 1,024 records and the frame byte budget.

Result-sequence and live-row page reads observe committed state. Do not infer
general read-your-writes behavior from staged metadata; the typed progress
services maintain their own operation-local drafts. Live-row pages use an optional exclusive
signature cursor, so the first page includes signature zero; signatures must
increase strictly. Unsupported backend paging fails explicitly. Hold the
existing processing owner across a multi-page read to exclude writers.

Staged metadata, outbox and live-row changes commit or roll back with index
mutations. The plugin cannot commit independently. The owner's bounded
`BootstrapState` service also persists provider intent.

An indexed continuous model may declare `committed_input_progress` with one declared
input port. It then uses `read_input_checkpoint`, `stage_input_checkpoint` and
`recover_input_progress` in its existing processing operations. The Host owns
the reserved checkpoint encoding and derives recovery from the actual committed
store. Generic checkpoint writes cannot bypass these typed progress operations.
The host serializes commit/publication for this opt-in path and publishes no
staged cursor. The existing progress limits apply: 1 MiB, 4,096 combined
checkpoint/transport entries, and the source-position byte bound.

`PluginComponentProxy::committed_input_progress()` exposes the standard
`SourceProgressView` without I/O or a forwarding task. Recovery is visible with
`recovered: true` and `ready: false`; successful component startup separately
enables readiness/admission. Failed or cancelled work fences the view without
advancing its last committed checkpoints. Stop revokes old views and subscriptions;
fresh readers for a later activation cannot be substituted behind old handles.
This profile publishes stream or source progress, including real sequence zero.
`stage_progress_checkpoint` preserves logical positions independently of
`stage_input_transport`; `stage_bootstrap_watermark` does not fabricate a consumed
transport position.

The view is data-only. Host construction can separately obtain the processing
owner's exact `QuerySourceProgress` resource through `processing_progress_owner()`
for existing source/coordinator bindings. One canonical publication backs both
interfaces and retains no storage owner. `stage_bootstrap_complete` persists the
bootstrap marker and publishes it only after the actual commit. Only a
component with a configured bootstrap stages it, so a ready owner without one
reports `bootstrap_complete = false`.
The graph-owned volatile `input_progress` binding
remains separate and is not offered by a factory declaring committed progress.
Factories without this opt-in acquire no progress publisher or extra gate.

Query processing uses `prepare_input_progress` and
`stage_prepared_input_progress` to reuse the existing graph source/producer
validation, duplicate rules, opaque-position policy and transport bookkeeping.
Successful operations must stage their prepared input. The actual graph-provided
progress owner is bound exclusively, not replaced by a same-named resource.

Factories can explicitly declare `volatile_processing` for actual memory
providers. That profile retains indexes and evaluator state across a healthy
quiescence, publishes successful input progress and provides
`reset_volatile_state` without an atomic/restart claim. Persistent atomic-state
requests remain unavailable. `state_info` reports the actual profile;
`physical_time` uses the bound query clock, and `next_emission_sequence` reserves
the actual catalogue transport counter so replacement cannot reuse a sequence.

`durable_bootstrap = Some(input_port)` requires that input's indexed processing
and committed progress. The component returns
`BootstrapInput::Durable(handler)` from `bootstrap_input()`: a
`PluginDurableBootstrapInput` that reports whether bootstrap is
configured/completed, consumes streamed initialization through `bootstrap`,
atomically stages watermarks/completion state in `bootstrap_completed` and
discards partial state in the required `reset_bootstrap`. The Host bootstraps it
over its `bootstrap` input edges, forwards its actual owner's state service to
the provider session, awaits cleanup, and keeps normal processing and reads behind the completion
barrier. Progress-bound providers must retain the exact local owner; external
views or matching names are not accepted as ownership.

`durable_output` uses typed `read_delivery_progress` and
`stage_delivery_progress` operations. The Host owns destination encoding,
fingerprints, actual group handles and the preflight publication used by graph
reconciliation/retirement. Generic checkpoint writes cannot replace these
records. The component returns a `PluginDurableOutput` from
`PluginContinuousModel::durable_output()`: its required `delivery_completed` trims
delivered output and its required `resume_delivery` reschedules pending output
after an unchanged binding. Construction is refused when the handler differs
from the declaration, so a durable continuous model cannot fall back to the
notification-only default that retains nothing.

Use `HostProcessing::run_output` for work that may append a retained output;
ordinary `run` is for metadata, bootstrap and replay-counter operations.
The opt-in `OutputProcessingWork` descriptor has its own exact header; the
base C tables remain unchanged and unsupported hosts reject the descriptor.
For shared destinations, the Host reserves capacity before beginning the actual
transaction and enlists the validated retained envelope using the existing
`TransactionGroupMutation` mechanism. Progress/binding publication is also a
group mutation and runs only after commit, before the group gate is released.
Cancellation/failure retains the owner's existing fencing/cleanup rules.

Factories that also declare `non_atomic_publication` can accept an explicitly
selected persistent non-atomic profile. Direct constructors and graph
resources use `PluginProcessingResource::with_publication` (direct
constructors through `create_component_with_processing_resource`). This is not an implicit fallback
when atomic qualification fails, and it cannot join a shared transaction group.

For phased publication, `run_deferred_progress` commits evaluation/input state
without exposing its progress. The next output operation must call
`resume_input_progress` and finish successfully before that metadata is published.
Only one bounded, generation-fenced metadata draft is retained; there are no
rows, indexes or transaction handles in it. Further input/work cannot bypass the
pending completion. `validate_input_progress` reuses the normal admission rules
without staging input, so invalid input can be rejected before committing a
publication marker.

Non-atomic reset uses separately committed intent, staged checkpoint clearing
and explicit completion. `begin_non_atomic_reset`, `reset_non_atomic_state` and
`finish_non_atomic_reset` preserve intent outside cleared query state. A
bootstrap reset cannot complete before its completion marker; resource deletion
requires a cleared result head. The existing query plugin's protocol determines
when these operations are authorized. The services never grant atomicity to
independently committed output.

`reset_state` requires the actual atomic bundle and staged checkpoint clearing.
It preserves provider intent for bootstrap retry, not explicit resource deletion.
It cannot discard pending delivery during reset or clear bound durable
destinations. `reset_generation` distinguishes a confirmed cleared incarnation
from unidentified state; no success-shaped fallback adopts a partial store.

`initialize_reset_output(sequence)` preserves a logical output baseline after an
authorized bootstrap reset. The Host grants it once, only in that reset operation,
before readiness and with no bound destinations. It stages the baseline and
delivery position together; it cannot acknowledge live output, skip pending
delivery, survive into another operation, or follow permanent resource deletion. Ordinary
sequence advancement and delivery validation remain unchanged.

A continuous model declaring `continuations` returns its
`PluginContinuations` handler (`has_pending_emissions`, `continue_transform`)
from `PluginContinuousModel::continuations`, and one declaring `wakeups` its
`PluginWakeups` handler (`wakeup_source`, `on_wakeup`) from `wakeups`; a
reaction declaring `HostServices::reaction_batching` returns its
`PluginReactionBatching` handler (`policy`, `handle_batch`) from
`PluginReaction::batching`. Each is present exactly when declared, and
construction refuses a component whose handlers differ from its factory's
declaration. It may additionally declare
`startup_continuation`. After successful startup the host schedules one
`continue_transform` call before admitting input, allowing recovered output to
be replayed without waiting for another source event. Return an empty batch with
no pending work when there is nothing to replay. Ordinary continuous models that do
not opt in acquire no extra startup work.

Index failures retain their `IndexError` category across the boundary;
provider-specific error objects are represented by their display text. A failed
or abandoned state request cannot be ignored to commit the operation. Stopping
the binding cancels and joins its accepted operations, including handles that
the plugin never polls.

The host owns serialization, commit, rollback and cleanup. An interrupted or
uncertain commit fences the owner, and non-atomic or volatile providers retain
their existing guarantees rather than gaining atomicity. A failed operation can
therefore leave partial state on a non-atomic provider. Calls are bounded, and
late requests fail explicitly. The indexed query plugin uses these services for
memory and persistent atomic operation, including bootstrap, archive reads,
input-progress validation, Core future evaluation and delivery. Its ordinary
factory adapter binds the existing query clock and catalogue transport counter.
Its explicit non-atomic profile uses the same Core evaluator and the existing
shared publication/reset protocol.

## Transaction-owned scheduled work

A continuous model other than a Continuous Query can declare `scheduled_processing`, alongside
`indexed_processing`, `committed_input_progress` and `wakeups`. Its
`ServiceBindings::processing` carries the same `HostProcessing` owner as other
indexed continuous models. `processing.scheduling()` returns the negotiated
`HostScheduling` observer; return its `wakeup_source()` from the continuous model's
`PluginWakeups::wakeup_source`. No plugin scheduler task, private graph or second
transaction/session is needed.

The initial storage profile requires an actual complete atomic result bundle,
persistent checkpoints and declared process-restart durability. The current
no-op memory provider and explicitly non-atomic publication are rejected rather
than given a rollback guarantee. Existing query scheduling, including its
memory and non-atomic profiles, is unchanged.

All mutations belong to a `HostProcessing::run` or `run_output` operation:

| Context operation | Contract |
|---|---|
| `request_scheduled_work(ScheduledRequest)` | Create an absent component-local key with a physical deadline and opaque payload. An occupied key is an error. |
| `scheduled_work(key)` | Read the current transaction's request, including changes made earlier in that operation. |
| `replace_scheduled_work(token, request)` | Replace the exact pending incarnation, keeping its business key and assigning a fresh token. |
| `cancel_scheduled_work(token)` | Cancel the exact pending incarnation; stale, absent or currently claimed work is an error. |
| `claim_due_scheduled_work()` | Claim one request eligible under the Host physical clock. The queue pop remains inside the current transaction. |
| `complete_scheduled_work(token)` | Complete that operation's exact claim together with its business-state and retained-output writes. |

An operation cannot succeed with an outstanding claim. Failed or cancelled
work never commits the claim; confirmed rollback restores requests, component
state and output together. Cancellation or an uncertain commit fences the
existing owner and requires its normal awaited cleanup/reconstruction. Request
tokens are not proof of commit: publish them to application callers only after
the enclosing processing call succeeds. Replacement uses a new random
incarnation so a token returned by rolled-back work cannot match a later
request with the same key.

Keys contain 1-256 UTF-8 bytes without NUL. Each payload is at most 64 KiB;
there are at most 4,096 outstanding requests and at most 1 MiB of encoded
scheduling metadata per component. Exceeding any bound fails the operation.
The Host persists metadata in its reserved scheduling checkpoint and requests
in the existing Core future queue, in the same actual transaction as component
state. Generic checkpoint writes, raw future-queue mutations and generic state
reset cannot bypass these typed operations.

`HostScheduling::next_deadline()` observes only the last committed deadline.
It performs no storage transaction and never consumes work. Deadline
publication follows successful commit under the existing processing
serialization; shared transactions use the existing committed-mutation hook.
Startup reconstructs the observation from persisted requests, and stop revokes
pending observations before releasing storage. The common `CommittedSchedule`
and `FutureWakeup` policy is also used by the query plugin.
Clock changes affect physical eligibility, not input timestamps or provenance.

For Host construction, bind a `PluginProcessingResource::new(provider)` as the
factory's `processing` dependency. Direct construction can use
`PluginComponentFactory::create_component_with_processing_resource(id, config, scope,
&resource)`. An explicit `PhysicalClock` can be supplied with
`resource.with_scheduling_clock(clock)` for controlled-clock operation. Only
scheduled-processing factories accept that clock. A DrasiLib
`ContinuousModelTestControl` serves a continuous model built on the continuous
model runtime instead: its `PHYSICAL_TIME` reads the control's time, and the
control's drains wake it.

For a graph `ResourceHandle`, include
`.with_claims(drasi_lib::graph::state_store_claims(provider.as_ref()))`
as in [indexed processing](#optional-host-owned-indexed-processing).

For due output, use `run_output`: claim, change business state, append the
retained output, stage its sequence and complete the claim in that one
operation. Declare `durable_output`, continuations and startup continuation
when using the existing output-retention service. Reconstruct and replay
unconfirmed output before new work, then use `PluginDurableOutput::delivery_completed` to advance
delivery progress. One committed completion is not exactly-once external
delivery; a failed delivery can replay the same logical output identity.

**Plugin ABI negotiation:** the strict manifest capability selects the
version-1 `ScheduledProcessing` extension of the existing processing creation
service. It has its own exact header, version, reserved fields and read-only
observation callback. The SDK rejects a base table for a scheduling factory,
an unexpected scheduling table for an ordinary factory, and malformed or
unsupported extension versions. Transaction requests still use the same
revocable mailbox, with no plugin commit method. Base ABI 0.1.0 layouts
and envelope wire version 1 are unchanged.

The stateful delayed-emission continuous model in
[`host-sdk/tests/fixtures/scheduling_fixture.rs`](../host-sdk/tests/fixtures/scheduling_fixture.rs)
exercises this contract without a query evaluator. The standalone
[`scheduling`](../host-sdk/tests/scheduling/main.rs) tests use actual
RocksDB storage, both Tokio flavors, static tables and a separately built
library. They cover due output without new input, rollback,
replacement/cancellation and real process exits before/after request and
completion commits. The focused Host service tests additionally hold an
overdue request before commit and check that it cannot wake the graph.
This is not qualification of other storage providers, shared-storage application
combinations or the mixed SQLite/query/non-query CW-82 application.

## Optional host-owned delivery-reaction completion

Declare `HostServices::delivery_reaction` as `External` or `Transactional`, with a
handled, non-snapshot reaction descriptor; the delivery-reaction extension carries only its
operations.
Return `Component::DeliveryReaction` for a `PluginComponent + DeliveryHandler`, or
`Component::TransactionalDeliveryReaction` for a `PluginTransactionalDeliveryReaction`. Ordinary
`Component::Reaction` factories retain their existing behavior and acquire no ledger.
A delivery reaction is always constructed with the Host's delivery service bound.

The Host owns the existing `DeliveryRunner`, its bounded progress records,
transaction and cleanup. The runner makes one attempt per delivery; the graph
retries a failed delivery in place. `PluginComponentFactory::create_delivery_reaction` accepts the
actual `StateStore`, `DeliveryOptions` and stable graph/component
scope.
Graph factory construction instead requires exactly one `delivery` dependency:
a `ResourcePurpose::StateStore` resource holding `DeliveryReactionResource { provider, options }`,
with the store's claims. Delivery requires `keyValueState` and `persistence`.
The resource is managed through the graph's existing dependency lifecycle; no
provider handle crosses the ABI. Requested failure survival is checked against
the constructed indexes, not a backend name. Server recipes are a separate layer.

Each batch transfers its complete envelope once. The SDK independently derives
and compares its content/subscriber identity before any effects, then retains one
bounded batch. Subsequent calls contain only generation, operation index and
stable operation key (at most 4096 bytes). Keys exclude retry transport identity
and replacement configuration. A stale generation cannot handle or release a
replacement batch; an active call prevents batch retirement. Ending a batch is
memory cleanup, never an acknowledgement.

External handlers return success only after actual destination completion.
Their `DeliveryItem::id` supports destination-side idempotence; a successful
external effect can repeat after a crash before local progress commits. Progress
alone is not external exactly-once delivery. Classify known transient and
permanent errors with `DeliveryFailure`. Queued/accepted responses are not
handled completion.

Transactional handlers receive the non-cloneable `HostTransactionContext`.
State and each operation's completion commit in the same actual host transaction.
All commit-sensitive state must live in that context: no independent writers,
external effects, background workers, nested transactions, or commit-sensitive
fields on the handler. Independent control/readiness interfaces are rejected.
There is no commit capability. Ignored failed, cancelled
or outstanding state requests reject completion. This is per-operation atomicity,
not whole-batch or whole-source-transaction visibility. Persisted handling mode
cannot be changed while reusing the same progress.

The Host retains the upstream envelope until all operations complete. Partial
completion resumes at the first unfinished operation after cleanup/reconstruction.
Cancelled/failed delivery requires stop before reuse; cancelled stop retains the
storage owner for a subsequent stop. A panicked delivery reaction remains damaged after
cleanup and must be reconstructed. Activation and restart recheck negotiated
mode and actual storage guarantees. None of these services adds a graph executor.

## Optional graph-owned source admission

Declare `HostServices::source_admission` only for a single-output source. The
binding is optional: `ServiceBindings::admission` is `None` when the graph binds
no admission channel, and the source then keeps its unbound behavior.

`HostAdmission` is a retained C capability, not a Rust graph handle. Its
immutable `identity()` allows configuration-only validation of the bound scope,
component and output stream. Its async methods register/retire producers, read
producer status/receipts and admit input. A producer session plus consecutive
sequence identifies a retry. Identical retained input returns its original
receipt; conflicting or expired retries reject. Success follows graph validation
and the outgoing QoS transaction, not receipt into a plugin queue or completion
of a reaction's external effects.

The host factory's optional `admission` resource dependency selects the actual
enabled `QosChannel`; all graph outputs must use that same channel. No second
source journal or volatile publication queue is allowed in this mode. The host
does not call `next`, and the SDK rejects an alternate `NEXT` publication.
Listener failures must therefore call `report_failure`, including unexpected
successful listener exit. It is synchronous, bounded, and independent of admission
capacity; a failure during startup is retained until graph processing begins.
Workers still require owned cancellation and joining before restart.

`AdmissionErrorKind` distinguishes busy/full, stale sessions, invalid sequences,
expired/conflicting retries, pending obligations and uncertain writes.
`AcceptanceUnknown` and `MetadataUnknown` mean the operation might have committed;
resolve/retry the same identity instead of advancing or allocating a new one.
Lost or malformed responses after submission remain uncertain. Cloned handles
share one retained host owner; replacement revokes callbacks even if a plugin
keeps a clone. Neither this interface nor successful loading grants once-only
external effects.

## Optional read-only source progress

Declare `HostServices::source_progress`; the bound owner arrives in
`ServiceBindings::source_progress` (optional). The recovery extension carries
only the instance retention declaration and is required when a factory
declares the service. Missing, malformed or undeclared services fail
explicitly.

The host creates the source's own port view for a factory that declares the
service; the factory's optional `source_progress` dependency names only the
state-store resource that keeps that view. The host retains the view locally
and gives the plugin only a `HostSourceProgress` C capability; the view's
identity is the source itself. A bootstrap coordinator created with it serves
any subscriber of the source with that subscriber's own progress
(`SourceProgressView::serves`). Call `reader()` to pass the same external reader to a source.
The SDK requires the source's `recovery_reader()` to return that actual reader,
not a same-named substitute or a locally fabricated owner. A declared replay
retention boundary must name its subscriber. A reader without guaranteed retention
is allowed, but does not establish replay guarantees.

The view's snapshot reports the oldest position its running subscribers saved;
a stopped or failed subscriber does not hold it. While no running subscriber
holds the source's history (every subscriber is stopped or failed, or there is
none), the snapshot sets `history_unheld`. Keep history beyond the confirmed
position only up to the source's configured limit, release the oldest beyond
it and record the loss, so a subscriber that returns behind it takes a new
snapshot or fails. Never fail writes because of retained history.
The limit is each source's own: PostgreSQL
[`stoppedHistoryLimitBytes`](../sources/postgres/CONFIGURATION.md) (WAL behind
the server's WAL end, 1 GiB by default), SQLite
[`stoppedHistoryLimitBytes`](../sources/sqlite/CONFIGURATION.md) (journal bytes,
by default up to `maxJournalBytes`; a full journal retires its oldest
transactions), MySQL the server's binlog expiry
([`binlog_expire_logs_seconds`](../sources/mysql/CONFIGURATION.md)) and SQL
Server its [CDC cleanup retention](../sources/mssql/CONFIGURATION.md).

Only the host proxy supplies local owner evidence to the graph. Recovery assertions
still compare the actual transaction owner's resource by pointer identity.
Retention declarations are captured at construction and checked on activation;
they are not recomputed or sent for each envelope. Admission and a separate replay
progress binding cannot be combined on one source.

Snapshots preserve readiness, admitting/recovered/bootstrap flags, persistence,
reset generation, source and stream checkpoint identities, unsigned sequences,
binary source positions, transport positions and failures. Each frame is bounded
to **1 MiB** and **4,096 combined checkpoint/transport entries**. Subscriptions
are independent and coalescing, with at most **16 per binding** and one active
wait per subscription. Successful reads mark only the returned version observed;
cancelled waits and failed serialization do not consume progress. Reads are
memory-only; waits use caller-polled watch operations, without a forwarding task,
host runtime, database access or writable progress mirror.

Proxy destruction, replacement and failed construction revoke retained capabilities.
Pending waits wake and stale reads fail explicitly. Plugins must still stop and
join their workers before replacement. No write, acknowledge, reset or commit
operation is exposed. Unbound fast sources allocate no progress capability or
subscription, and data envelopes remain unchanged.

The Host SDK's `recovery_fixture` **test-only cdylib** exercises the real SQLite
source against a host-owned RocksDB query, including uncommitted replay,
whole-transaction results, committed journal retirement, reconstruction and stale
callback rejection. Build it before Host SDK unit tests:

```sh
CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3 cargo build -p drasi-host-sdk --example recovery_fixture
```

This proves the read-only service, not production database plugin registration.
The same test-only library also supplies the synthetic bootstrap fixtures below.

## Internal source/bootstrap coordination

The `bootstrap_coordination` table pairs a source with query-owned
bootstrap providers when initialization must share the source's actual engine
and leases. It is not a general plugin service or application SQL API.

The source factory constructs one `PluginSourceBootstrapCoordinator` without I/O.
Its `SourceBootstrapProgress` contains the source's port view. This
bootstrap reader is active under the coordinator resource lifecycle, even before
the live source is ready. `create_source` receives the separately negotiated
`SourceBootstrapLiveProgress` and the source's bound `ServiceBindings`; the
returned source must use that exact live view, not substitute the bootstrap
view. Both refer to the same underlying owner,
which the Host verifies by identity.

Source and paired bootstrap resources depend on this graph-owned coordinator.
The source library alone owns its snapshot/live worker coordination. A paired
bootstrap factory validates `SourceBootstrapPairing::metadata()` and calls
`open()` to transfer the original source-allocated bootstrap handle. Existing
preparation, bounded snapshot polling, completion-state and awaited-stop
operations remain unchanged; no extra snapshot executor or SQL worker is added.

One coordinator serves every subscriber of its source: `open(query, progress,
labels)` receives the requesting subscriber's own progress. A coordinator that
catches returning subscribers up from the source's history returns `true` from
`catches_up()`, matching `BootstrapCoordination::catch_up` in the source's
description, and implements `open_catch_up(query, progress, labels, after)`.
`after` is the subscriber's saved `SourceCatchUp`, also carried in the pairing
metadata as `catch_up_after`. The returned provider's snapshot is the source's
own changes after that position, in the source's order, and its completion
watermark is the position the read reached. Its preparation returns
`ResetRequired` when the source no longer retains those changes, so only that
subscriber resets or fails, as its recovery policy says. The read must not
delay the source's live stream or its other subscribers. The default
implementation answers `CatchUpFailure::Unsupported`.

A source that takes no snapshot for a new subscriber (it starts from a
configured position) can still catch returning ones up: its offer does not
require the provider (`required: false`), and `open` returns
`LiveStartProvider`, whose session completes at once with nothing, so the
subscriber starts with the live stream.

The binding preserves source/configuration/instance/graph identity. A component
generation may change while the coordinator resource remains valid, but a second
source instance cannot acquire it until the old instance releases its ownership.
Resource retirement permanently fences new acquisitions; cancelled or failed
cleanup does not authorize revoking readers or discarding worker leases.
Ordinary factories and standalone file bootstrap need no coordinator.

## Optional query-owned bootstrap

The independent `drasi_plugin_bootstrap` entry point exposes
`PluginDefinition::with_bootstrap_factories`. Bootstrap-only libraries use
`PluginDefinition::new_with_bootstrap(id, version, Vec::new(), bootstrap_factories, schemas)`
instead of registering a dummy processing component. Empty libraries still
reject, and the host validates the complete factory catalogue at load time.
Metadata-only inspection validates the advertised extension table without
calling the plugin entry point; catalogue discovery happens during loading.
The Host publishes each bootstrap factory as a graph factory with the
`BootstrapProvider` role; see "Bootstrap ports and provider components".
The Host SDK exposes the negotiated `PluginLibrary::bootstrap_factories()`.
Plugin-side factories return `PluginBootstrapProvider`; only the host-side
`PluginBootstrapFactory::create_provider` returns a real
`SubscriberBootstrapProvider`. Factories only configure providers: preparation
and snapshot work remain subscriber-owned sessions.

A factory declares whether it requires source progress. Both SDK and Host reject
missing, undeclared or wrong-graph bindings. The provider's `recovery_reader()`
must preserve the actual supplied reader, including during preparation. Query
activation verifies the actual local progress owner, not matching names.
Dropping the host provider revokes foreign progress callbacks even if an old
snapshot handle remains retained.

Preparation and snapshot creation may use the borrowed `BootstrapState` service.
Its bounded request mailbox is served inside the host's original query-state
borrow, never by transferring a Rust pointer or spawning another executor.
Initialization state is **1..=65,536 bytes**. A failed, cancelled or unfinished
state request invalidates the operation even if the plugin ignores its error;
retained callbacks are revoked before the operation returns. Persist intent
before external initialization effects. The final `completion_state()` is
returned to the query and committed with its watermarks/completed marker, not
written eagerly by the bridge.

Completed bootstrap is reused on healthy restart. `has_pending_snapshot()`
defaults to false and requests an additional snapshot only when preparation has
produced new work, such as a source subscription without a checkpoint. Initial
bootstrap and explicit reset can request a snapshot without that refresh signal.
Preparation still permits exactly one snapshot before cleanup and reuse.

Snapshots transfer one envelope per caller-polled operation. Control frames are
bounded to **1 MiB**, with **4,096 watermarks** per response; envelopes retain the
existing **64 MiB** wire bound. Stream generations prevent an old stream from
reading or cancelling its replacement. No-snapshot replay, refresh and explicit
reset requirements stay distinct; failures never become empty snapshots.

Dropping a stream requests cancellation. The owner must await `stop()` before
releasing storage or replacing the provider. Cancelled/failed cleanup retains
the provider and blocks reuse until cleanup completes. Panicking stream state
remains unusable even after worker cleanup; replace that provider. The shared
plugin I/O drivers service timers/I/O, but the host polls all bootstrap operations.
Current-thread Host tests include a separately built fixture, real RocksDB
snapshot/handover commits, reconstruction without resnapshotting, and preserved
initialization intent after cancelled startup. These coordinated-recovery cases
are framework fixtures, not a production live database source.
The independent
[`drasi-bootstrap-provider-sqlite`](../bootstrap-providers/sqlite)
library now provides ordinary read-only file snapshots and is exercised through
real native C entry points, including errors, stream replacement and two hosted
queries on both runtime flavors. It deliberately has no durable handover or
source-progress binding.

### On-demand credentials

A factory that also declares `HostServices::credentials` receives
`ServiceBindings::credentials: Option<CredentialService>` when the graph binds
an identity resource. Call
`credentials.request(CredentialRequest::new().with("scope", scope)).await` at
any time from START until STOP completes, or during an erasing DISPOSE; this is
how a long-running component refreshes expiring tokens. Outside that window a
request fails `CredentialErrorKind::Closed`. A request has at most 32
properties (keys `[A-Za-z0-9._-]`, up to 128 bytes; values up to 4096 bytes);
documented keys are `hostname`, `port`, `scope`, `audience`, `resource` and
`username`. The identity resource's fixed context overrides the component's
properties. The Host allows four requests in flight per component (`Busy`
beyond that) and caches nothing.

## Provider factories

A plugin can publish provider factories in addition to, or instead of,
component and bootstrap factories:
`PluginDefinition::new_with_providers(id, version, providers)` or
`definition.with_providers(providers)`. Each factory returns a
`ProviderFactoryMetadata` (`ProviderFactoryMetadata::new(identity, role,
configuration_version, &config::Schema)`): its kind and implementation
version, resource role, role protocol version, configuration version, schema
and details (every field described, lowerCamelCase keys), for a secret store
or an identity provider `max_concurrency` (1..=64, default 16,
`with_max_concurrency`; a state store declares none), the kind's capability
lists (`new` declares the role's: `KindCapabilities::secret_store()`, whose
kind provides `secrets`, `identity_provider()`, `identity`, and
`state_store()`, `indexedState` and `keyValueState` with `persistence` as
may-provide; `with_kind_capabilities` may add to them, and the definition
refuses lists whose `provides` differ from the role's; the Host gives each instance
its kind's `provides` and derives `persistence` from the instance's declared
durability: guaranteed survival of a process restart) and its fingerprint
version (`with_fingerprint_version`). `ProviderFactoryMetadata::fingerprints`
computes a resource configuration's state and runtime fingerprints from the
schema's change marks, as for components. Kinds follow
`<publisher>.<role>/<name>`. `validate` is pure and `create` is
configuration-only; a `validate` refusal that names its setting
(`ConfigurationRefusal`) crosses the providers extension structured
(`Failure::refusal`), so DrasiLib refuses the definition at that setting. A
state store implements the required `StateStoreFactory::durability`, and what
it provides follows from it (`state_store_claims`); there is no separate
`declare` to under-declare. readiness I/O belongs in the resource's `open`, cleanup in
`close`. The SDK exports them through `drasi_plugin_providers`
(the `export_plugin!` macro adds the symbol).

| Resource role | Factory trait | Resource trait | Host resource purpose |
|---|---|---|---|
| `secretStore` | `SecretStoreFactory` | `SecretStore::get_secret(name) -> SecretValue` | `SecretStore`, resolves `secret:`/`secret-json:` references |
| `identityProvider` | `IdentityProviderFactory` | `IdentityProvider::get_credentials(&CredentialRequest) -> Credentials` | `Identity` |
| `stateStore` | `StateStoreFactory` (feature `state-stores`) | `StateStore` | `StateStore` |

`ResourceRole` has these three roles; `ResourcePurpose` describes how a
resource is bound and has thirteen values. `ProviderFactory`,
`ProviderFactoryMetadata` and the ABI `providers` extension deliberately keep
their names. A temporary state store keeps both storage services and loses
only `persistence`. The SDK's `ModelState` names a continuous model's own
key-value state, not the state-store resource.

- Provider errors are `ProviderError { reason, message }` with reason
  `notFound`, `denied`, `invalid` or `unavailable`; only `unavailable` is
  retryable. Messages must never contain secret material.
- `SecretValue` (at most 64 KiB) has no `Display` and a redacting `Debug`.
  Secret names are 1..=1024 bytes without control characters. There is no
  listing call. A secret store's own configuration may use only environment
  references.
- Requests run concurrently up to `max_concurrency`, and only after OPEN
  succeeds; a panic damages the provider and every later request fails
  PANICKED.
- State stores are static-only: they need the `state-stores` feature (which links
  `drasi-core`) and the ABI export refuses them. Hosts link them with
  `PluginLibrary::from_definition`, which takes them out with
  `PluginDefinition::split_state_stores`. Because the Host constructs the
  factory, it may hold Host objects such as a shared memory budget.

With the `test-support` feature, `testing::secret_store_conformance` and
`testing::identity_conformance` drive a definition through the exported
providers extension (present and missing secrets, bounds, redaction, declared
concurrency, CLOSE) and `testing::ProviderUnderTest` drives single operations.

## Remaining limitations

Arbitrary Rust resource injection across the ABI is not implemented. Query
construction, atomic/non-atomic publication, snapshots/outbox,
subscriptions, scheduling and selected graph-owned resource bindings are
implemented. Reconfiguration uses the graph's actual replacement/lifecycle
contract; it must not swap a running component's resources behind its owner.
Source injection is limited to the negotiated admission and progress bindings.
Unsupported capabilities/interfaces are rejected. Query semantic metadata and
query-row **data schemas** may be used by other continuous models and reactions, but they
do not themselves provide a recoverable query engine.
