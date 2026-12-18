# Continuous Middleware: configuration

`drasi-continuous-model-middleware` runs a named pipeline of stateless middleware
over each change: `drasi.continuous-model/middleware` keeps no state, and
`drasi.continuous-model/stateful-middleware` maintains the transformed current state
as a stateful continuous model. What they do is in the [README](README.md);
the checklist they meet is the [continuous model standard](../STANDARD.md).

## Kinds

Every kind is implementation `1`, configuration version `1`, with ports `in`
and `out` (`drasi.graph-change`).

| Kind | State | Current state of `out` |
|---|---|---|
| `drasi.continuous-model/middleware` | none | its input's current state, transformed on read; none for a pipeline with a `map` step |
| `drasi.continuous-model/stateful-middleware` | the transformed current state | its own materialized output |

## Fields

One flat object. Keys are camelCase and unknown keys are refused. The
**Change** column gives each field's change mark
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks));
`state` is the unmarked default, and derived settings never count as a change.

| Field | Kinds | Type | Default | Change | Meaning |
|---|---|---|---|---|---|
| `middleware` | both | array of `{name, kind, config}` | required | state | Named middleware declarations. Names are unique |
| `pipeline` | both | array of names | required | state | Declared names applied in order. An empty pipeline passes its input through |
| `stream` | both | string, derived | the `out` stream | — | DrasiLib fills it (`<component id>/out` unless `streams` names one) and refuses a definition that writes it |
| `bootstrap` | stateful | boolean, derived | — | — | True when the component's `bootstrap` names a provider or an input supplies starting state |
| `volatile` | stateful | boolean, derived | — | — | True when the component's `stateStore` is volatile (`memory`) |
| `publication` | stateful | `atomic` or `nonAtomic`, derived | `atomic` | — | The component's `publication`; volatile state is always atomic |
| `recovery` | stateful | `strict` or `autoReset` | `strict` | runtime | What happens to retained state that cannot be reused. `autoReset` requires `bootstrap` |
| `resetConfiguration` | stateful | boolean | `false` | runtime | Reset retained state when the configuration changed |
| `outboxCapacity` | stateful | integer | `1` | runtime | Committed outputs retained for replay and restart delivery, at least 1 |

`middleware[].kind` is one of `decoder`, `map`, `parseJson`, `promote` and
`relabel`; the schema publishes the list and the graph refuses any other kind
when it binds the component. Each kind's `config` is described in the
[middleware crate](../../../middleware/README.md) and the
[middleware reference](../../../docs/reference/middleware-model.md#which-middleware-fits).
`unwind` and `jq` are available only in the
[Continuous Query](../query/CONFIGURATION.md).

## Example

```yaml
sources:
  ticks: {kind: drasi.source/counter, config: {count: 10}}
continuousModels:
  projected:
    kind: drasi.continuous-model/stateful-middleware
    inputs: [ticks]
    config:
      middleware:
        - {name: rename, kind: relabel, config: {labelMappings: {Counter: Projected}}}
      pipeline: [rename]
```

## Capabilities

| Kind | Provides | May provide | May require | Record namespace | Updates |
|---|---|---|---|---|---|
| `drasi.continuous-model/middleware` | volatile output identity | `startingState` on `out` | none | from its input | none in place |
| `drasi.continuous-model/stateful-middleware` | `startingState` on `out` | `persistence`; durable or volatile output identity; `restartableOutput`, `replay` and `atomicCommit` on its output | `persistence` of the `processing` slot; `restartableOutput` of each input; `stableComponentIds` | from its input | none in place |

The stateful kind declares its claims with the shared stateful continuous
model rules: in memory it has a volatile identity; on a persistent store it
has a durable identity with `replay` (and `atomicCommit` under atomic
publication). The stateless kind gives `startingState` only as a relay of its
input's.
