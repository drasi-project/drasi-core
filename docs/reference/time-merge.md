# Merge sources by source-change time

`SourceTimeMergeModel` is an opt-in continuous model under
`drasi_lib::graph`, the built-in kind `drasi.continuous-model/source-time-merge`.
It combines declared source streams into one nondecreasing source-time
stream, including reordering events from the same source. It is available
without a feature flag.

```mermaid
flowchart LR
    A[Orders source] --> M[SourceTimeMergeModel]
    B[Payments source] --> M
    M -->|out: ordered source events| Q[Continuous Query or reaction]
    M -.->|late: optional separate output| L[Late-event handler]
```

This is a processing component, not a pipe option or a change to configured query
scheduling. `InputMergePolicy::EventTimeAcrossStreams` (a definition's
`inputMerge: eventTime`) compares only available producer heads and keeps
each producer's order. To use the merger, explicitly place it before the
query or reaction that needs its ordered output.

## Source-time contract

Every input must have `SystemMetadata::timestamp()` set to the **time the data
changed at the source**, on a comparable time basis across sources. The source
adapter must supply that value. `GraphChangeCodec::encode_source_event` carries
`SourceEventWrapper.timestamp` into this field; callers of `encode_change` must
provide its timestamp argument.

Missing timestamps are errors. The merger never substitutes receipt time,
processing time, a record property or a source sequence. It cannot detect an
adapter falsely labeling receipt time as source time, or correct clock skew
between independently clocked sources.

Inputs must arrive in each producer's increasing logical sequence order;
timestamps within that sequence can move backwards. The merger orders retained
envelopes by timestamp, then the source's index in `sources`, then logical input
sequence. Timestamp precision is preserved. Equal-time events are not late;
the tie rule applies to events buffered together, not unseen events that arrive
after an equal-time output.

An envelope is indivisible: operation order within its change set is preserved.
The merger does not split a multi-operation source event into independently
timed records. Every input must be ordered by event time
(`ChangeOrdering::EventTime`); an input ordered by producer sequence is refused
("source-time merge cannot reorder producer-sequence inputs"), and so are
scheduled query control notifications. Query result envelopes are not
supported inputs.

## Configuration and construction

All input and output ports use the supplied executable `Schema`. The usual
graph-change schema is `GraphChangeCodec::schema()`. Other source-event schemas
can be supplied directly.

```rust,ignore
use std::num::NonZeroUsize;
use drasi_lib::graph::*;

let definition = SourceTimeMergeDefinition {
    graph_id: "orders-processing".into(),
    id: ComponentId::generate(),
    sources: vec![
        StreamId::try_new("orders/out")?,
        StreamId::try_new("payments/out")?,
    ],
    output_stream: StreamId::try_new("merge/out")?,
    late_output_stream: None,
    reorder_window_ms: 2_000,
    max_wait_ms: 5_000,
    idle_timeout_ms: Some(10_000),
    max_buffered_events: NonZeroUsize::new(10_000).expect("positive limit"),
    max_buffered_bytes: NonZeroUsize::new(16 * 1024 * 1024).expect("positive limit"),
    late_policy: LateEventPolicy::FailAndRetain,
};
let merger = SourceTimeMergeModel::new(definition, GraphChangeCodec::schema())?;
let observations = merger.subscribe();
```

Supply the object in a component batch
(`ComponentBatch::builder().continuous_model(name, Box::new(merger))`, added
with `DrasiLib::add_components` or the builder's `with_components`) or with the
graph builder's `continuous_model(name, model)`. Connect each declared
producer output to the merger's `in` port. Bind `out` to
`definition.output_stream` and connect it to the next component's input. With
routing enabled, bind and connect `late` too. All declared ports must connect.
This API supplies a constructed component. Its `configuration()` result is
inspectable, but does not turn the object into a reconstruction recipe.

### In a graph definition

A definition declares the merger as a continuous model of the built-in kind.
Its `config` takes the authored settings; DrasiLib derives the rest:

```yaml
continuousModels:
  ordered:
    kind: drasi.continuous-model/source-time-merge
    inputs: [orders, shipments]
    stateStore: main
    config:
      reorderWindowMs: 5000
      maxWaitMs: 30000
      idleTimeoutMs: 60000
      maxBufferedEvents: 100000
      maxBufferedBytes: 268435456
      latePolicy: route
reactions:
  sorted:
    kind: drasi.reaction/application
    completion: handled
    inputs: [{from: ordered, pipe: {kind: qos, stateStore: main, capacity: 64}}]
  stragglers:
    kind: drasi.reaction/application
    completion: handled
    inputs: [{from: ordered, port: late, pipe: {kind: qos, stateStore: main, capacity: 64}}]
```

The order of `inputs` is the equal-time tie rank (`inputStreams`). The
component's store (its `stateStore`, else `defaults.stateStore`, else the
volatile `memory` store) decides durability (`volatile`). On a durable store
DrasiLib keeps the buffer in a generated `sourceTimeMergeStorage` entry on that
store, bound to the `storage` slot, and every subscriber must read the merger
through a durable pipe such as `qos`: a plain input is refused at the
subscriber's input, naming `DurableAcceptance`. On a volatile store the merger
keeps nothing across restarts, and plain inputs are enough. `latePolicy: route`
adds the `late` port; `latePolicy` decides the merger's ports, so it takes no
reference. Writing a derived setting (`graphId`, `componentId`, `stream`,
`inputStreams`, `volatile`) is refused: "`…` is a derived setting (`…`):
DrasiLib fills it in from the graph, and an author never writes it".

### Factory-owned construction

`FactoryRegistry::standard()` includes `drasi.continuous-model/source-time-merge`, implementation
version `"1"` and configuration version `1`. It supports the graph-change
schema, including `FailAndRetain`, `Route` and `Discard`. Custom executable
schemas still use the object-based constructors.

`definition.specification(None)` describes a volatile merger.
`definition.specification(Some(storage_id))` describes a durable merger using
an actual `SourceTimeMergeStorage` resource. Both store the flat settings a
graph definition writes (`reorderWindowMs`, `maxWaitMs`, `idleTimeoutMs`,
`maxBufferedEvents`, `maxBufferedBytes`, `latePolicy`: `failAndRetain`,
`route` or `discard`) and the derived `graphId`, `componentId`, `stream`,
`inputStreams` and `volatile`; the graph and component IDs must match their
real owners. The `late` port's stream is the one the graph binds to it. For a `DrasiLib`
instance, use `core.graph_info().await?.id` as the definition's graph ID.
No component or storage is opened while describing the specification.

```rust,ignore
let specification = definition.specification(None)?;
let factories = FactoryRegistry::standard();
let factory = factories.get(&specification.implementation).unwrap().clone();
let mut addition = ComponentAddition::from_specification(
    ComponentName::try_new("merge")?,
    specification,
    factory,
)
.bind_stream(PortId::try_new("out")?, definition.output_stream.clone());
if let Some(stream) = &definition.late_output_stream {
    addition = addition.bind_stream(PortId::try_new("late")?, stream.clone());
}
let handle = core.add_component(addition).await?;
```

Connect the declared producer streams to `in` and the outputs to their subscribers.
The factory checks the actual incoming bindings, rather than deriving source
membership from component names: it refuses a construction whose `in`
bindings are not exactly the declared streams ("time merge requires exactly
its declared source streams connected to in"). `wait_created()` reports
construction failures; missing connections and resources remain visible
dependency waits.

A stored configuration (the form `apply_desired_state` takes) declares a
durable merger's storage as a `sourceTimeMergeStorage` resource entry, which
the Host SDK's `HostManagementResources` resolves
(`drasi_host_sdk::management::source_time_merge_storage` builds one):

```yaml
kind: sourceTimeMergeStorage
implementation:
  name: drasi.host/source-time-merge-storage
  version: "1"
configurationVersion: 1
component: 3f0c9a52-7d1e-4b8a-9a43-0c1b2d3e4f50   # the merger's component ID
stateStore: indexes
```

The `drasi.host/source-time-merge-storage` implementation name is not a
plugin factory kind: the Host compares it, with the configuration version,
with the implementation it supports before it opens the storage. Declare
`indexes` (a `stateStore` entry) as this graph-owned resource's sole
`StateStore` dependency, and bind the storage resource to its merger's
`storage` slot only. A graph definition writes none of this: DrasiLib
generates the entry on the merger's store. The merger requires persistent
atomic checkpoints and asynchronous cleanup; volatile providers and shared
transaction groups are rejected. Durable outputs still require their own
lossless durable pipes, such as separate `qos` journals with replay receipts.

The storage resource owns acquired transactions before constructor validation,
and retains an in-flight acquisition across cancelled construction or cleanup
waits. One actual component lease prevents aliasing the owner even when callers
supply matching instance, graph and component names.
Factory storage uses the actual instance, graph and component identities;
it does not adopt a direct constructor's older storage namespace. Reopening the
same recipe and scope resumes the existing processing state. Restoring a saved
configuration does not rewind the frontier, held inputs or pending output.

| `SourceTimeMergeDefinition` field | Definition setting | Meaning |
|---|---|---|
| `sources` | derived `inputStreams`, from `inputs` | Fixed, unique input streams, 1 through 256; also equal-time tie rank |
| `reorder_window_ms` | `reorderWindowMs` (required) | Permitted backwards movement behind each active source's greatest observed timestamp; zero is allowed |
| `max_wait_ms` | `maxWaitMs` (required) | Positive maximum event residence before it becomes eligible to emit |
| `idle_timeout_ms` | `idleTimeoutMs` | Optional positive inactivity interval; `None` keeps quiet sources in the early-release calculation |
| `max_buffered_events` | `maxBufferedEvents` (required) | Positive retained-envelope count, including held input and unconfirmed output |
| `max_buffered_bytes` | `maxBufferedBytes` (required) | Positive total complete binary input-envelope bytes, including context, lineage, held and pending input |
| `late_policy` | `latePolicy`: `failAndRetain`, `route` or `discard` | `FailAndRetain` by default; explicit `Route` or `Discard` alternatives |
| `late_output_stream` | none: the stream the graph binds to `late` | Required exactly for `Route`; distinct from every other configured stream |

`SourceTimeMergeDefinition::descriptor` refuses a definition outside these
bounds, for example "time merge requires 1..=256 declared source streams",
"a late output stream is required exactly when the late policy is Route" and
"merge wait and idle timeout must be positive".

Graph/component/output identifiers are limited to 256 bytes. Each source's
normalized progress key plus serialized producer identity is limited to 4096
bytes. These bound persistent identity bookkeeping.

The byte quota is **not total process memory**: tree nodes, source receipts,
observers, output metadata, serialization buffers and backend caches are
additional costs. An individual oversize envelope is rejected rather than
allowed to exceed the quota. Capacity exhaustion returns
`SourceTimeMergeError::Capacity` without admitting or acknowledging that input.
There is no internal overflow queue, implicit eviction or automatic retry.
Its upstream owner must retain/replay rejected input if lossless recovery is
required. Size the window for the expected input rate and wait interval.

## Release and waiting

An event may be released early when its time is no later than **every active
source's highest observed time minus `reorder_window_ms`**. A source with no
observed event blocks that early release until it becomes idle, if configured.
Idle tracking starts at activation and refreshes only on new admissions, not
duplicate retries. A returning source becomes active again.

Alternatively, expiration of any buffered event's `max_wait_ms` makes that
event and all earlier buffered events eligible. Output remains time-ordered.
Local monotonic time controls these waits only; it never supplies event time.
If all sources are idle, the residence deadline still applies; idleness is not
a watermark claiming completeness.

The graph drives timer wakeups while sources are quiet and drains buffered work
after finite sources exhaust. The merger emits at most one envelope per
continuation and waits for output acceptance before continuing. Thus
`max_wait_ms` is an **eligibility bound, not a delivery deadline** under
downstream backpressure or a stopped graph.

There is no explicit source-watermark protocol and no per-source exhaustion
watermark. Reorder windows, idleness and maximum waiting make bounded-lateness
tradeoffs; they cannot guarantee knowledge of all future source events.

## Late events and monitoring

An input is late only when its timestamp is strictly less than the last
main-output timestamp.

| Policy | Result |
|---|---|
| `FailAndRetain` | Retain the admitted event, return typed `SourceTimeMergeError::Late`, and block further processing/start until explicitly resolved |
| `Route` | Send the event on `late`, annotated with `drasi.time-merge.late-after`; never insert it into `out` |
| `Discard` | Explicitly acknowledge/drop it, increment counters and emit a warning |

Routing and discarding do not move the main-output time frontier backwards.
The late outlet is in late-arrival order, not a second sorted stream.

`subscribe()` returns a coalescing watch receiver of
`SourceTimeMergeSnapshot`: running/persistence state, buffer count/bytes,
main-output frontier/count, late/discard/retry counters and the held envelope.
The main-output count includes a prepared, unconfirmed emission. Retry counts
are local to the constructed instance. Observations are not a durable event
history or a downstream completion acknowledgement. Processing errors also
surface through the normal graph component failure/inspection path; direct
callers can downcast the returned `anyhow::Error`.

To explicitly abandon a held event, stop the owner, inspect/export the held
envelope, then call `discard_held_event().await`. It removes only that event and
keeps its admission receipt, other buffered input and the output frontier.
Restart then resumes the remaining stream. With a graph-owned instance, await
graph cleanup and release that graph before constructing an administrative
owner against the same storage. Do not open a competing storage owner.
There is no automatic correction of a query's already-published state.

## Durability and recovery boundaries

`new` retains state across clean stops of the same object but not reconstruction
or process loss. `new_durable(definition, schema, provider).await` requires its
own persistent Core transaction owner with persistent checkpoints and async
cleanup. It rejects volatile providers and shared transaction groups.

Admissions, source receipts, buffered input, output time frontier, held input,
producer identities and unconfirmed output are saved atomically. Successful
buffer-only processing commits before the graph acknowledges input. Stop
quiesces storage; interrupted mutations and uncertain commits fence the owner
until cleanup and reconstruction. Reopen validates the exact configuration,
schema, receipt identities, counts, bounds and pending-output relationships.
It does not silently reset damaged or incompatible state.

An unconfirmed output replays with the same producer incarnation and logical
sequence but a new transport identity/sequence. Main and late outputs have
independent logical sequences. The original payload stays shared in memory;
source identities, source times and context remain in the output and lineage.
Downstream queries checkpoint the merger's immediate producer progress, not
the now-reordered original source sequences.

Every durable output branch must negotiate durable acceptance, replay, FIFO,
backpressure and explicit acknowledgement. The merger releases an output only
after **all branches accept it**, not after downstream business effects finish.
For deduplication across a crash between acceptance and confirmation, use
separate-store `QosChannel` journals with `QosRecoveryOptions::Replay`.
Their actual tracked destination membership stays pinned while any buffered,
held or unconfirmed work remains. Durable pipes without replay receipts may
redeliver duplicates; this continuous model does not claim exactly-once external
effects. Input loss before admission still requires upstream retention.

Each source retains the exact latest admitted retry receipt. The same logical
input/content is a no-op; conflicting content or changed producer identity is
an error. Older receipts fail explicitly rather than being silently skipped.
Explicit persistent producers must start at logical sequence one and advance
consecutively. A higher output incarnation of the same producer begins a new
numbering; a lower one is a duplicate when it is resent through a journal and
is refused as the producer's clock going back from a live producer. A durable
merger refuses input from a volatile producer unless that input reaches it
through a journal (a connection in `StartContext::persistent_connections`).

Reconstructing starts a fresh full residence wait for buffered events and a
fresh inactivity interval; downtime does not manufacture source-time progress.
Clean stop/start of the same object keeps existing residence deadlines.
Durable mode writes a **whole bounded snapshot** on each state transition,
including output confirmation. This favors straightforward atomic recovery,
not large-window disk throughput: serialization and write cost grow with the
retained buffer. Choose practical bounds and measure with the actual backend.

## Focused verification

From the Core repository root:

```bash
cargo test --locked -p drasi-lib --test transactions time_merge
cargo test --locked -p drasi-host-sdk --test reconstruction_recipes
```

These cover source-time ordering, equal-time ties, exact wait/idle boundaries,
buffer quotas, late policies, query provenance, both Tokio flavors, quiet and
finite producers, backpressure cancellation, RocksDB reconstruction, uncertain
commit/cancellation fencing, output replay and damaged snapshots.
The Host cases additionally restore factory definitions on a clean instance,
preserve secret references and resource dependencies, and verify that failed or
cancelled restoration leaves declarations visible and storage cleanup owned.
