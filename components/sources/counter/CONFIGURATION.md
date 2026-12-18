# Counter source: configuration

`drasi-source-counter` emits a finite sequence of inserted `Counter` nodes,
each with an integer `value`. It is a volatile example source: a restart or
reconstruction starts the sequence again. What it does is in the
[README](README.md); the checklist it meets is the
[source standard](../STANDARD.md).

## Kinds

| Kind | Implementation | Configuration version | Ports |
|---|---|---|---|
| `drasi.source/counter` | `1` | `1` | `out` (`drasi.graph-change`) |

## Fields

One flat object; unknown keys are refused. The **Change** column gives each
field's change mark
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks));
`state` is the unmarked default.

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `stream` | string, derived | the `out` stream | — | DrasiLib fills it (`<component id>/out` unless `streams` names one) and refuses a definition that writes it |
| `count` | integer | `10` | state | Events emitted, at least 0; `0` emits none |
| `start` | integer | `0` | state | First value, any `i64` |
| `step` | integer | `1` | state | Signed increment per event. The whole range from `start` must fit an `i64` |
| `intervalMs` | integer | `0` | live | Delay between events, at most `86400000` (one day); `0` emits without a timer. Applied in place, keeping the emitted count, next value and sequence |
| `paused` | boolean | `false` | runtime | Start paused until a `drasi.counter.resume` control |

The custom controls `drasi.counter.pause` and `drasi.counter.resume` take a
null payload.

## Example

```yaml
sources:
  ticks: {kind: drasi.source/counter, config: {count: 100, start: 1, intervalMs: 500}}
```

## Capabilities

| Kind | Provides | Requires | Record namespace | Updates |
|---|---|---|---|---|
| `drasi.source/counter` | none | none | the component's ID | in place: `intervalMs` |

It accepts control messages. Its output carries no persistent producer
identity, so do not feed it to subscribers that need restart-stable input.

## Updates and removal

| Change | What happens |
|---|---|
| `intervalMs` | Applied to the live counter in place, inside a Pause or while it is stopped |
| `paused` | A new counter is built (`runtime`) |
| `count`, `start`, `step` | A new counter is built and its subscribers' state is rebuilt or reset (`state`) |

Removing the counter erases nothing: it owns no state.
