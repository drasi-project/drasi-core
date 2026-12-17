# Continuous Arithmetic

`drasi-continuous-model-arithmetic` provides one kind,
`drasi.continuous-model/arithmetic` (implementation `"1"`, configuration `1`),
built by `ContinuousArithmeticFactory`. It is the reference transactional
continuous model of the [continuous model standard](../STANDARD.md).

```sh
cargo build -p drasi-continuous-model-arithmetic --features dynamic-plugin
```

## What it computes

For each inserted, replaced or updated element it replaces the integer
property `field` with `(value + add) * multiply` and writes the number of
batches handled so far into `counterProperty`. Deletions pass through.
Overflow and a non-integer `field` fail the batch, and an update that removes
`field` passes the removal through unchanged. Both `in` and `out` use
`GraphChangeCodec`, and each record keeps the namespace it arrived with.
Every field and default is in [CONFIGURATION.md](CONFIGURATION.md).

## Profiles

- **Standalone** it is a volatile continuous model: it keeps only its batch
  count in memory, numbers its outputs under a volatile producer identity that
  is new for every construction and names the constructing instance and
  graph, and needs the complete numeric value on every update. Its outputs
  own their progress boundary (`Origin`), so a subscriber resumes from the
  model's position ([DESIGN.md](DESIGN.md)). It has no bootstrap input and
  serves no snapshot.
- **As a transaction step** (`Capabilities::transactional`) it keeps its
  batch count, last value and the previous image of each element in the
  step's transaction state, so an update merges with the element's previous
  properties. The host's transaction model commits that state with the output
  and owns rollback, recovery and replay
  ([transactional arithmetic](../../STANDARD-COMPONENTS.md#transactional-arithmetic)).

The two paths never run on one object: a started standalone object refuses
transaction steps.

## Lifecycle and recovery

Its lifecycle is passive apart from Start and Stop, which open and close the
standalone path; it has no workers, wakeups or continuations. A Stop and
Start of the same object keep its producer identity and batch count; a new
object (after a rebuild or a process restart) starts the count again under a
new identity. It owns no state outside the process, so an erasing Dispose has
nothing to remove.

## Limitations

- It has no management: every configuration change rebuilds it.
- Standalone, an update must carry the complete value of `field`.
- It does not process scheduled (`Future`) changes.
