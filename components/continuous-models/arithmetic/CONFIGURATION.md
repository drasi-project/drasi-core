# Continuous Arithmetic: configuration

`drasi-continuous-model-arithmetic` transforms one integer property of each record
as `(value + add) * multiply` and counts the batches it has processed. Alone it
keeps no state; as a step of a host transaction it keeps its counter in the
transaction's state. What it does is in the [README](README.md); the checklist
it meets is the [continuous model standard](../STANDARD.md).

## Kinds

| Kind | Implementation | Configuration version | Ports |
|---|---|---|---|
| `drasi.continuous-model/arithmetic` | `1` | `1` | `in`, `out` (`drasi.graph-change`) |

## Fields

One flat object. Keys are camelCase and unknown keys are refused. No field
carries a change mark, so changing any of them is a `state` change
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)).

| Field | Type | Default | Meaning |
|---|---|---|---|
| `stream` | string, derived | the `out` stream | In a graph definition DrasiLib fills it (`<component id>/out` unless `streams` names one) and refuses a definition that writes it |
| `field` | string | `value` | Integer property transformed. Nonempty; differs from `counterProperty` |
| `add` | integer | `0` | Signed amount added first, any `i64` |
| `multiply` | integer | `1` | Signed multiplier applied after the addition, any `i64` |
| `counterProperty` | string | `batch_count` | Output property holding the batch count. Nonempty; differs from `field` |

Overflow and a non-integer `field` fail the batch. Updates need the complete
numeric value unless the component is a transaction step, where a patch merges
with the element's previous state.

The kind has no management, so every configuration change rebuilds the
component and its batch count starts again.

## Example

```yaml
sources:
  ticks: {kind: drasi.source/counter, config: {count: 10}}
continuousModels:
  scaled:
    kind: drasi.continuous-model/arithmetic
    inputs: [ticks]
    config: {add: 2, multiply: 4, counterProperty: scaled_count}
```

## Capabilities

| Kind | Provides | May provide | Requires | Record namespace | Other |
|---|---|---|---|---|---|
| `drasi.continuous-model/arithmetic` | volatile output identity | none | none | from its input | its outputs own their progress boundary (`Origin`); transaction participant (`transactional`) |

As a step of a host transaction it stores `batches`, `last_value` and previous
element images in that step's transaction namespace; the host commits state
and output together and owns rollback and replay
([transaction model](../../../docs/reference/transaction-model.md)).
