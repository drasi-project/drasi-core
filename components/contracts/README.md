# Drasi contracts

Shared identifiers, envelopes, schemas, message codecs and component interfaces
belong here rather than in the query runtime. Both the host and plugins
use the same definitions and encoding implementations.

There is no graph executor, query evaluator, language parser or storage backend
in this package. Sources, continuous models and query outputs share the graph-change
contract; query-specific metadata is optional for generic graph subscribers.
Shared graph values and the canonical `ComponentId`/`ComponentName` types come
from `drasi-core-types`.
`QueryJoinConfig` and `QueryJoinKeyConfig`, their validation, and semantic-order
normalization are shared by DrasiLib's query authoring and the query plugin. They convert to
the existing Core join models; join matching and indexing do not live here.
Owned-worker helpers use the caller's Tokio runtime and do not create an executor.
`OperationFailures` preserves all typed operation/cleanup causes without requiring
the runtime; `drasi_lib::error` re-exports that same type. `SourceProgressView`
exposes the actual provider's read-only publication and subscriptions, never local
transaction ownership or a copied progress registry.
`QueryResultSnapshot` is a snapshot of result rows, not query configuration.

The runtime remains responsible for graph membership, actual storage ownership,
query processing and recovery. Plugins use explicit host capabilities,
not concrete runtime objects.

The `telemetry` module defines observation catalogues, stable scopes, profiles,
trace-only parent sampling and bounded registration validation. The catalogue,
policy, portable carrier and registration types are backend-neutral. The
shared `metrics` facade adapter is used by the library and static SDK, avoiding
two implementations of recorder registration. It installs no recorder or
exporter.

The catalogue distinguishes input envelopes, newly published result-row changes,
and handling attempts. Query engine time excludes result hooks and commit;
bootstrap, scheduled evaluation, and replay retain distinct count semantics.
Persistence entries describe supported framework observations, not engine
statistics. Checkpoint lag requires known, compatible query/checkpoint progress;
unsupported values are absent rather than zero. `TelemetryLifetime` supplies
shared revocation, and `LocalMetricBinding` supplies generation-local counter
accounting for static emitters and Host SDK callbacks. Cloned/re-registered
handles share the same local total; absolute updates become host increments.
Retirement resets registered custom gauges and rejects stale updates.

Bounded span/log/metric records are transport data, not Rust ABI layouts.
`PluginTelemetry` is a local integration interface; the plugin SDK translates it
to the separately negotiated telemetry ABI. Span collection and metric
updates do not require the optional OTel adapter. With `otel-context`,
`OpenTelemetrySpanProcessor` lets completed records and
ordinary host spans share one host processor without replacing IDs/timestamps.

The host owns one `MetricRegistrationContext` per recorder and shares its clones
across instances. Incompatible same-name definitions fail atomically before
recorder calls; identity values are not part of schema identity. Definitions and
series are bounded and retained rather than silently evicted. The default limits
are documented in the
[library guide](../../lib/README.md#telemetry-foundations).

`ExecutionContext` carries an optional validated `TraceContext`: trace/span IDs,
sampling flags and bounded W3C trace state. It contains no live span, transaction
or component identity and is not serializable as event data. `InputEnvelope`,
`OutputEnvelope` and `EnvelopeMessage` carry it separately from `ChangeEnvelope`.
Never put tracing metadata in `ProcessingContext`, annotations, rows or receipts.

The carrier also supports an optional transient `HandledBranchContext`: either
an owned timing lease or an explicit unavailable reason. Trace replacement keeps
this ownership intact; batch trace-parent selection does not select a timing
origin. The frozen V1 `encode()` rejects timing-bearing contexts rather than
silently discarding them. `without_handled_branch()` is only for an explicitly
diagnosed unsupported boundary; it is not permission to inherit a new origin
on the receiving side.

`HandledBranchTracker` is a backend-neutral implementation of host-owned timing
state, created once per graph only when explicitly enabled. It supports bounded origin/lease/branch
records, idempotent required-row completion, once-only branch success, and cleanup
after the last live lease without age-based expiry. Ownership APIs return
opaque owner/lease identities; clocks and Rust objects never become transport
payloads. Acquisition and release must be balanced separately from the
callback context's own retain/release lifetime.

The default bounds are 16,384 accounting records and 8 MiB of record/key/row data.
Map and allocator overhead is additionally record-count-bounded, not included in
that byte counter or claimed as process RSS. On capacity loss, further new branch
admission for that origin is sealed while already admitted branches can finish.
Typed errors and `HandledBranchDiagnostics` expose rejected work; there is no
overflow queue, eviction of a live branch, or unbounded completed-history cache.

Enable the runtime measurement with
`TelemetrySettings::with_handled_branch_latency(HandledBranchLimits::default())`.
It remains off in every profile unless opted in, and metric disablement/exclusions
still take precedence. The histogram is in seconds, per fully handled
query-output envelope and reaction, with `query_id` and `phase=steady`. Queue
acceptance, administrative forwarding, progress confirmation and acknowledgement
are not completion. The host starts at framework source publication/admission,
not a persisted event timestamp or a source's polling wait.

Timing uses separately negotiated telemetry V3 frames and host callbacks.
V1/V2/base tables and event/persisted codecs stay unchanged. Imported carriers
acquire host leases; reply buffers retain them until the receiving host has
imported them or released the buffer. Never substitute native clocks. Capability
gaps and missing/ambiguous origins are exposed in diagnostic snapshots, not
fabricated histogram observations. Reconstructed output, bootstrap and
scheduled-only work without an original live timing owner remain untimed.

`ExecutionScope` supplies poll-safe restoration
and explicit worker capture. A scope owns local dispatch/component bindings;
only its portable execution context belongs on a work-item queue. The optional
`otel-context` adapter integrates with a host-composed `tracing-opentelemetry`
layer using its default context activation. It installs no subscriber/exporter.
The adapter feature brings the tracing integration's OpenTelemetry dependencies;
DTO-only builds do not enable them.

Owned worker helpers distinguish component lifetimes
from child operations. `spawn_owned_component_worker` (and its blocking variant)
retains the receiving component binding with an empty default event context.
`spawn_owned_scoped_worker` / `spawn_owned_scoped_blocking_worker` preserve a
short initiating operation, such as a snapshot. All retain the existing
ownership-before-spawn and cancellation-safe joining contract, and all report a
worker panic to the observer installed with `observe_worker_panics`. Components
use these helpers, so worker logs stay attributed to the component. The
unscoped `try_spawn_owned_worker` and `spawn_owned_blocking_worker` are for
Host and SDK work that has no component binding.

`TraceContextAdapter::prepare_operation` supplies parent/root and bounded links
before the first span context extraction or entry. `BatchTraceParent` selects a
shared parent or ordered, deduplicated links without retaining an unbounded
intermediate list. The runtime validates positive `TraceLinkLimits`; hosts must
align their count/byte limits with their tracing backend. The optional
`TelemetrySampler(host_root_sampler)` supports configured new-root policies
while always inheriting valid parent decisions. This is host composition, not
an automatically installed provider or exporter.

Input/output struct literals include `execution_context`; the context-free
constructors leave it empty. Forward the input
context explicitly, or use `OutputEnvelope::with_current_context()` when producing
work inside a restored scope. Raw constructors remain context-free; the host
fills missing processing-output context from the actual producing operation.
Query replay explicitly chooses a new attempt context, never a persisted or
unrelated caller's trace. See [portable execution context](../../lib/README.md#portable-execution-context).

`ComponentId` is a validated UUID, serialized as canonical UUID text.
`ComponentName` is separate, case-sensitive graph-owned metadata; renaming does
not change the UUID or existing connections. Authoring `ComponentReference`
strings select names, even when the string looks like a UUID; `{"id":"UUID"}`
selects an existing identity explicitly. Plugin IDs, implementation versions,
graph/instance IDs and business-record namespaces remain their own identifiers.

JSON `EnvelopeCodec` and MessagePack `BinaryEnvelopeCodec` use format **3**.
Both reject other formats, including envelopes without component annotations.

The `definition` module holds the graph definition types (`GraphDefinition`
and its entries), plain serializable data that describes a whole DrasiLib
graph; DrasiLib reads and writes them as YAML and compiles them. It also holds
the schema markers a plugin's published schema carries: `DerivedSetting`
(`x-drasi-derived`), `ReferenceTarget` (`x-drasi-ref`), `NestedKind`
(`x-drasi-nested`) and a store plugin's location setting (`x-drasi-location`).
With the `schema` feature, `graph_definition_schema()`
generates the format's JSON Schema; the committed
`schemas/graph-definition.schema.json` must equal it (a test regenerates it
with `DRASI_UPDATE_SCHEMAS=1`).

`ConfigurationConstraint` supplies validated, inline JSON Schema constraints for
identity-bearing nested settings. A position that names a component carries
`x-drasi-ref: component`; `output_aliases()` carries the derived
`inputLabels` marker. Configuration admission, graph admission,
and discovery use the same constraint. Execution inputs contain UUIDs only;
assigned query authoring inputs retain explicit name and ID reference forms.
Schema references and base URIs are rejected; configuration validation performs no
external schema resolution.

Published envelopes have a maximum ancestry depth of 1,024
(`MAX_LINEAGE_DEPTH`). JSON and binary decoding, encoding and binary size
measurement enforce the same bound. `ChangeEnvelope::try_derive` checks it before
derivation; `derive` may construct a deeper in-memory value, which publication
rejects. Lineage destruction is iterative and preserves other shared branches.
