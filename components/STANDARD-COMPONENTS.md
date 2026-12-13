# Counter, mock, middleware, view, capture and arithmetic components

These six [independent component crates](PLUGINS.md) supply real graph components through plugin ABI
**0.1.0**, independently of the Source/Reaction/Bootstrap ABI **0.19**.
Earlier layouts are rejected; rebuild the host and the required libraries together.
The package uses the workspace version; that version is not its ABI version.
Each plugin identity is its component's package name. Implementation versions
are `"1"` and configuration versions are `1`.

| Implementation | Role | Configuration |
|---|---|---|
| `drasi.standard/counter` | `EnvelopeSource` | `stream` derived; `count=10`, `start=0`, `step=1`, `intervalMs=0`, `paused=false` |
| `drasi.standard/mock` | `EnvelopeSource` | `stream` derived; `dataType={"type":"generic"}` (`counter`, `generic`, `sensorReading` with `sensorCount=5`, `mesh=false`), `intervalMs=5000` |
| `drasi.standard/middleware` | `ContinuousModel` | Required `middleware`, `pipeline`; `stream` derived; declared stateless kinds `decoder`, `map`, `parseJson`, `promote`, `relabel` (the schema rejects others at binding) |
| `drasi.standard/stateful-middleware` | `ContinuousModel` | The same pipeline configuration and kinds, plus the stateful continuous model options `bootstrap`, `volatile`, `publication`, `recovery`, `resetConfiguration`, `outboxCapacity`; maintains the transformed current state |
| `drasi.standard/view` | `ContinuousModel` | Required `middleware`, `pipeline`; `stream` derived; same declared kinds and shared pipeline as `middleware`, over complete images (insert-only map rules); maintains projections and recorded output associations as a stateful continuous model |
| `drasi.standard/capture` | `EnvelopeReaction` | `path` required; `append=false` |
| `drasi.standard/arithmetic` | `ContinuousModel`, optional transaction participant | `stream` derived; `field="value"`, `add=0`, `multiply=1`, `counterProperty="batch_count"` |

Every data port uses `GraphChangeCodec::schema()`. Sources expose `out`, reactions
expose `in`, and continuous models expose both. A derived `stream` is the stream of
the `out` port: in a graph definition DrasiLib fills it (`<component id>/out`
unless the definition's `streams` field names one) and refuses a definition
that writes it; a host building a configuration by hand supplies it.
Configuration getters return the complete normalized configuration, including
defaults, never transient counters.
Construction performs validation only; file/timer work begins in host-owned
lifecycle/data operations.

## Mock source

The [mock source](sources/mock/README.md) generates synthetic `counter`,
`generic` or `sensorReading` data (optionally with a `CONNECTED_TO` sensor
mesh) until it is stopped, publishes the data schema of its data type, and
ships the `drasi.standard/mock-bootstrap` provider in the same library. Like
the counter it is volatile. Its `intervalMs` applies in place.

## Volatile example pipeline

The counter emits a finite sequence of inserted `Counter` nodes. Each has an
integer `value`, an element ID derived from its emission number, and the configured
output stream. It rejects negative counts and ranges overflowing `i64`.

**The counter is a volatile example, not a persistent or replayable source.**
Reconstruction resets its position. Its `drasi.standard.counter.volatile`
annotation documents this but is not a recovery checkpoint or a persistent
producer identity. Do not use it to feed durable subscribers that require
restart-stable input. Durable tests instead supply exact host-owned input
identities/sequences.

The counter accepts dedicated control notifications:

```text
Custom { kind: "drasi.counter.pause",  payload: null }
Custom { kind: "drasi.counter.resume", payload: null }
```

Pause gates the next emission before its interval wait; it does not roll back an
in-flight operation. Control handling remains independent of a blocked `next()`.
Ordinary peer status notifications are advisory. Unknown custom commands and
non-null payloads fail explicitly.

The counter factory supports managed `intervalMs` updates using
`InPlace`/`Preserve`. The host pauses processing around the update; the component
keeps its UUID, emitted count, next value, sequence, and explicit control pause
state. Changes to count, start, step, stream, or the initial paused setting are
rejected rather than silently resetting the source. Stop/start of this same
object does not repeat `initialize`; final `dispose` does not delete other
components' state. Factory registration and an accepted factory-backed recipe
are required for managed updates.

The middleware factory reuses `MiddlewareModel`. For example:

```json
{
  "stream": "middleware/out",
  "middleware": [{
    "name": "rename",
    "kind": "relabel",
    "config": {"labelMappings": {"Counter": "Projected"}}
  }],
  "pipeline": ["rename"]
}
```

The selected middleware implementations are stateless. The surrounding continuous model
owns volatile sequencing/element bookkeeping and marks its producer identity as
nonpersistent. No jq feature or bundled jq build is required.

Choose the separate [Continuous View](continuous-models/view/README.md) when the
output must remain a projection of the current input dataset. It reconstructs
patches, retracts filtered/removed children and replaces changed output keys.
It runs on the same stateful continuous model runtime as the query: with a persistent
processing provider its retained inputs, output associations and output
survive restart, and it supports bootstrap, current-state, follow, replay and
rebuild. With `volatile`, each initialization starts a new output epoch.

The capture reaction writes one complete `EnvelopeCodec` JSON frame per line to its
configured file. `append=false` truncates on start; `append=true` preserves prior
contents. Successful handling means the write and flush completed, **not** fsync
durability, transactional external effects or exactly-once delivery. Cancellation
or an I/O failure can leave a partial line. Retained transaction output can be
redelivered and will be written again; a durable application reaction must implement
its own appropriate idempotency/acceptance contract.

## Transactional arithmetic

Arithmetic transforms integer properties as `(value + add) * multiply`, with
checked overflow and explicit type errors. Standalone execution is volatile and
requires complete numeric values on updates.

Opted-in execution uses the existing host `TransactionModel`: each step
borrows a transaction state capability. It stores `batches`, `last_value`
and previous raw elements only in that step's transaction namespace. Patches can
merge with previous raw element state; deletes remove that state. Each output
includes the configured batch-count property. Distinct steps can use the same
state keys without sharing state. No commit method, workers or external effects
exist in the participant.

For two steps with `add=2,multiply=1,counterProperty="first_count"` and
`add=0,multiply=4,counterProperty="second_count"`, input `value=3` produces
`value=20,first_count=1,second_count=1`. The container owns atomic state/output
commit and recovery. A retry of committed input may redeliver retained output
without rerunning either step.

When that host container uses `SharedStorageGroup` and participating QoS pipes,
both steps' state and the outgoing journal entries share its actual commit.
Journal acknowledgements still follow subscriber handling separately. Existing
participants need no additional shared-storage capability for this host-owned
arrangement, but must be built for the host's plugin ABI 0.1. It does not make
standalone arithmetic persistent.

The component supports serialized state `get/put/remove`, element
`get/put/remove`, and host-authoritative `derive` through the native C operations.
The Rust `TransactionContext`, trait objects, futures, `Arc` and `Bytes` never
cross the library boundary. Cancelling a step revokes its borrowed RPC capability;
the host remains responsible for draining already-submitted storage I/O and
rolling back its transaction.

## Build and execute the separate-library tests

From the `drasi-core` workspace:

```sh
mkdir -p target/native-standard-validation
export TMPDIR="$PWD/target/native-standard-validation"
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3
make build-test-plugins
cargo test --offline -p drasi-host-sdk --test plugin_pipeline
```

The pipeline test intentionally does **not** depend on these Rust crates. It loads
the four component libraries using public `plugins::load` and checks that
each exports exactly its own factory. `DRASI_PLUGIN_DIR` can select
another directory of the platform's `.dylib`, `.so` or `.dll` artifacts. A missing
binary is an explicit failure with the build prerequisite, never a skipped test.

The tests also exercise the shared family loader's path and directory discovery,
metadata-only scan, family-qualified registry identity, category/duplicate checks,
and graph/transaction factory registries using the actual plugin libraries.
They cover exact graph outputs, a mixed plugin/host graph, configuration
and topology reconstruction, lifecycle and codec rejection, independent control
while data is pending, cancellation, and real RocksDB-backed transaction state
isolation, error rollback, cancellation rollback and committed replay. A complete
durable graph additionally roundtrips host-owned RocksDB/retained-store recipes
and reconstructs its participants and reaction.
Shared-storage cases interrupt the actual commit before and after it takes effect,
both by cancellation and abrupt child-process exit. Reconstruction retries the
same input with one committed count per step and one acceptance in each of two
output journals. The required crash parent checks both child exits explicitly;
its ignored helper is not a skipped recovery scenario.

Plugin libraries are process-pinned; hot unloading is unsupported. Update,
snapshot, recovery, resource, and transaction capabilities are explicit
per-factory contracts, not properties of every plugin using this ABI. The
counter, stateless middleware, capture and arithmetic factories do not become
durable simply because their host has durable configuration or storage; the
view and stateful middleware are durable when bound to a persistent processing
provider.
