# Counter source: design

`drasi.source/counter` emits a finite, deterministic sequence of inserted
`Counter` nodes and then reports the end of its output. It is the smallest
source in this repository and an example to copy: a pull source with no
workers, no Host services and no state. The fields are in
[CONFIGURATION.md](CONFIGURATION.md); the rules it follows are the
[source standard](../STANDARD.md).

## Purpose and scope

The counter exists for tests, examples and demos that need a predictable
stream of changes. It reads no external system, is not restartable and is
not durable: a counter built again starts its values again from `start`.
Feed it only to subscribers that accept volatile input.

## Architecture

| Part | File | What it does |
|---|---|---|
| `CounterSourceFactory` | `src/lib.rs` | Publishes the kind, its schema and capabilities (`control`, `management` with `InPlace`), declares nothing, and builds the component and its control handler |
| `CounterSourceConfig`, `definition()` | `src/config.rs` | The configuration, its change marks and the range checks `declare` and `create` share |
| `CounterSource` | `src/component.rs` | The lifecycle hooks, `next` and management |
| `CounterControl` | `src/component.rs` | The `drasi.counter.pause` and `drasi.counter.resume` custom controls |
| `settings.rs` | `src/settings.rs` | Generated settings structs for DrasiLib's builder (`CounterSource { count, .. }`), kept current by a test |

The Host calls `next` on its own task, so the counter needs no worker: each
call computes the next value, waits `intervalMs` when it is set, and returns
one envelope.

## Data mapping

Each change is `SourceChange::Insert` of a node with the label `Counter` and
one property, `value`, an integer: `start + step × n` for the `n`-th
emission (from 0). The element ID is the emission number `n + 1` in the
component's namespace (`RecordNamespace::ComponentId`), and
`effective_from` is the same number: the counter has no source time. Each
envelope carries the `drasi.standard.counter.volatile` annotation.

## Ordering and numbering

Values and element IDs follow the emission order of one object. The
transport sequence on `out` increases by one per change and continues
across Stop and Start of the same object. A counter built again in the same
process starts above the floor the Host reports for `out`
(`StartContext::output_sequence_floors`), so its outputs are never at or
below what the port already carried, while its values start again.

## State

The counter owns no state, inside or outside the Host. It declares no
`erases_owned_state`; a preserving and an erasing dispose are the same
no-op.

## Lifecycle

| Hook | Behaviour |
|---|---|
| `initialize` | Nothing: construction validated the configuration. |
| `start` | Refuses a cancelled Start and a Start while running; continues the numbering above the sequence floor. |
| `pause` | Nothing to gate: the Host does not call `next` while paused. It records the Pause, which an in-place update requires. |
| `resume` | Clears the Pause. |
| `next` | Waits while the `drasi.counter.pause` control holds the counter, then `intervalMs`, then returns the next value; `None` after `count` values. |
| `stop` | Marks the counter stopped; `next` then fails until the next Start. |
| `dispose` | Nothing. |

There are two pauses. Host Pause stops the Host from calling `next`. The
`drasi.counter.pause` control holds the counter itself, even while the Host
keeps calling `next`, until `drasi.counter.resume`; `paused: true` starts
each new counter held. The control is independent of Host Pause and
survives Stop and Start of the same object.

## Management

The fingerprints plan each change: `count`, `start` and `step` are `state`,
`paused` is `runtime`, `intervalMs` is `live`. The live counter applies an
`intervalMs` change in place, inside a completed Pause or while stopped,
keeping its emitted count, next value, sequence and control hold; it answers
every other change as unsupported, so the Host builds a new counter. `apply`
refuses, leaving the counter unchanged, an update whose current
configuration is no longer the counter's, whose plan no longer matches, or
which arrives outside its boundary.

## Security

The counter reads nothing from outside the process and opens no listener.
Its control messages come from the Host.

## Failures

`declare` refuses a range that overflows `i64` at `count` and an
`intervalMs` above one day (86400000), a fixed maximum, so `declare` never
reads the clock. `next` fails when called
outside an activation, and when the control handler has been dropped while
the counter is held. The counter has no retries.

## Observability

The counter logs nothing; its progress is visible in the values it emits.

## Limitations

- Not restartable: a new object starts its values again.
- `intervalMs` is a sleep before each value, so time spent waiting for the
  Host adds to it.
- It publishes no data schema.
