# Native mock source: design

`drasi.standard/mock` generates synthetic graph changes for tests, demos and
examples. It reproduces the data of `drasi-source-mock` (`components/legacy/sources/mock`)
on the native ComputationGraph SDK, so graphs and system tests that used the
mock can move to native plugins. The same library exports the paired
`drasi.standard/mock-bootstrap` provider.

## Purpose and scope

- Generate `counter`, `generic` or `sensorReading` data on an interval, without
  any external system, until the source is stopped.
- Publish the data schema of the configured data type.
- Serve a fixed, deterministic bootstrap batch through the bootstrap provider.
- Let tests inject their own changes (feature `test-support`).

It is not a persistent or replayable source.

## Architecture

The source implements `PluginComponent`, `PluginSource` and
`PluginManagement`. It owns no workers: the Host pulls `next`, and each call
returns one change. A queue holds the changes of the current tick; `next`
returns the oldest queued change, otherwise an injected change, otherwise it
waits for the next tick of a `tokio::time::interval` (missed ticks are
delayed, not bursted) and queues the changes the generator produces for it.
Both waits are cancel-safe, and generation happens only once a wait has
completed, so a cancelled `next` loses nothing.

The generator state (tick number, inserted sensors, mesh) and the queue live
as long as the component object.

## Data mapping

Every element's namespace is the source's component ID, and every change is
encoded with `GraphChangeCodec` as its own envelope on the configured
`stream`, with sequence numbers 1, 2, ... per object. Element
`effective_from` is the tick's wall-clock time in Unix milliseconds; the
`timestamp` property is the same time as an RFC 3339 string (as
`drasi-source-mock` emits it; the published schema calls it `Timestamp`).

| Data type | Element | Properties |
|---|---|---|
| `counter` | Insert node `Counter` `counter_<tick>` | `value` (integer tick), `timestamp` |
| `generic` | Insert node `Generic` `generic_<tick>` | `value` (random 32-bit integer), `message` (`"Generic mock data"`), `timestamp` |
| `sensorReading` | Insert, then Update, node `SensorReading` `sensor_<n>` | `sensor_id` (`"sensor_<n>"`), `temperature` (float 20–30), `humidity` (float 40–60), `timestamp` |
| `sensorReading` with `mesh` | Relation `CONNECTED_TO` `mesh_ring_<i>` / `mesh_chord_<k>` from `sensor_<from>` (`in_node`) to `sensor_<to>` (`out_node`) | `strength` (float 0.3–1.0) |

Sensor selection: without a mesh, each tick picks a random sensor; its first
reading is an Insert and later readings are Updates. With a mesh, sensors
`0..sensorCount-1` are inserted in order first, then chosen at random.

The mesh appears in the tick that inserts the last sensor (it needs at least
two sensors): a ring `sensor_i → sensor_(i+1 mod n)` plus about `n/3` chords
that do not duplicate ring neighbours, each inserted with a random strength.
Afterwards, on every tick that is a multiple of 7 the first chord is rewired
(Delete, then Insert of `mesh_chord_<next>` between two sensors not yet
linked in that direction); otherwise, on every multiple of 3, the edge at
index `tick mod edges` gets an Update with a new strength. Links are never
duplicated and never loop.

Example: `sensorCount: 5, mesh: true` emits `sensor_0` … `sensor_4` (ticks 1–5),
then in tick 5 `mesh_ring_0` … `mesh_ring_4` and `mesh_chord_0`
(`sensor_0 → sensor_2`); tick 6 updates a sensor and `mesh_ring_0`; tick 7
updates a sensor, deletes `mesh_chord_0` and inserts `mesh_chord_1`.

## Schema

`PluginSource::source_schema_reader` returns the fixed schema of the data
type (no I/O): one node label with the properties above, plus the
`CONNECTED_TO` relation (`SensorReading → SensorReading`, `strength`) when
`mesh` is set. The Host serves schema reads while the source is active.

## Ordering and recovery

Changes are emitted in generation order; injected changes go before
generated ones not yet queued. The source declares untracked outputs and no
progress persistence. Reconstruction (a new object) restarts element IDs,
sensors and sequence numbers, so downstream state can see `counter_1` again;
do not feed durable consumers that require restart-stable input from it.

## Lifecycle

| Hook | Behaviour |
|---|---|
| `initialize` | Nothing to do. |
| `start` | Refused when cancelled (nothing changes) or already started. The first tick of each activation is immediate. |
| `pause` | No workers to gate: the Host does not pull a paused source, and injection is refused while paused. A cancelled Pause leaves the source running. A `next` pulled while paused waits until it is cancelled. |
| `resume` | Reopens injection; the interval continues (one immediate tick if ticks were missed). |
| `stop` | Drain and Abort are the same: no unit of work is in flight between pulls. Queued changes and generator state are kept, so a restarted object continues where it stopped. |
| `dispose` | Owns nothing. `erases_owned_state` is declared and both intents are a no-op that repeats safely. |

## Management

`intervalMs` changes apply in place (`InPlace`/`Preserve`, Pause boundary)
and take effect at the next tick, keeping element IDs, sensors and sequence.
`apply` also works on a stopped object; a running object refuses with
`Refused { now_requires: Pause }`. Apply checks that the request's current
configuration equals the object's, that the plan equals the assessment and
that the proposed configuration validates, and refuses otherwise without
changing anything. Assessment is pure. Every other change (`stream`,
`dataType`) is `Unsupported` and needs a new component.

## Bootstrap provider

`drasi.standard/mock-bootstrap` is quiescent and unpaired, and serves the
namespace of the source it is connected to (`ElementNamespace::ServedSource`):
the graph relation supplies the source and stream. It takes no
configuration. Each session emits ten Insert envelopes, sequences 1–10, of
`Bootstrap` nodes `bootstrap_1` … `bootstrap_10` with `value` (the sequence)
and `name` (the element ID) and `effective_from` 0, exactly as
`drasi-source-mock`'s provider. A query whose labels exclude `Bootstrap`
receives nothing. The stream owns no workers, so `stop` has nothing to do.

Its `Arc<str>` labels and properties cross the library boundary only as
serialized envelopes; the Host SDK test `computation_mock_source` drives it
through the loaded library and keeps the bootstrap-regression role of issue
#602 for native plugins.

## Test injection

With the `test-support` feature, `injection::injector(&component_id)` returns
the injector of the most recently constructed live source with that ID in
the same library, and the factory declares the control capability: a
`Custom { kind: "drasi.mock.inject", payload }` notification, whose payload is
a JSON `SourceChange`, injects through a loaded library as well. Injected
changes are accepted only while the source is started and not paused, at
most 1024 waiting. The conformance-kit probe uses this to offer events.
Without the feature the source has no control handler.

## Failure model

Invalid configuration fails construction. `next` on a stopped object fails.
An injected change the codec rejects fails the `next` that emits it.
Sequence exhaustion fails `next`.

## Known limitations

- Volatile: no checkpoint, replay or restart-stable identity.
- Randomness is not seedable by configuration.
- `timestamp` is a string, as in `drasi-source-mock`.

## Differences from `drasi-source-mock`

- Configuration is camelCase (`dataType`, `sensorCount`, `intervalMs`) with
  data type names `counter`, `generic`, `sensorReading`, as
  `drasi-source-mock`'s Server descriptor already accepted; `stream` is required.
- `intervalMs` is bounded to one day and `sensorCount` to 100000.
- A stopped and restarted object continues its element IDs;
  `drasi-source-mock` restarted its counter at 1.
- Each change is its own envelope pulled by the Host, rather than dispatched
  by a source task.
- `intervalMs` can be changed in place.
- Injection is a test-support feature and requires a running source.
