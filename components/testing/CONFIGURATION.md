# Test components: configuration

`drasi-test-components` holds deterministic components for tests of
component graphs and of changes to their configuration: one family across
roles, driven together through one in-process control. No production registry
includes them and the crate is not published. What each kind does, the
script and the control are in the [README](README.md); each role's standard
applies.

## Kinds

Every kind is implementation `1`, configuration version `1`.

| Kind | Role | Ports |
|---|---|---|
| `drasi.source/test-sequence` | source | `out` |
| `drasi.bootstrap-provider/test-sequence` | bootstrap provider | `snapshot` |
| `drasi.continuous-model/test-keyed-total` | continuous model, stateful | `in`, `out` |
| `drasi.continuous-model/test-map-filter` | continuous model | `in`, `out` |
| `drasi.reaction/test-recorder` | reaction | `in` |
| `drasi.reaction/test-delivery-recorder` | reaction, delivery | `in` |
| `drasi.reaction/test-results-view` | reaction | `in`, a snapshot input |

## Fields

Every kind takes one flat object and refuses unknown keys. The **Change**
column gives each field's change mark
([change marks](../../docs/reference/capabilities.md#fingerprints-and-change-marks));
`state` is the unmarked default. Every `stream` is derived: DrasiLib fills it
with the `out` stream and refuses a definition that writes it.

### `drasi.source/test-sequence`

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `seed` | integer | required | live | Selects the scripted sequence, `0..=u64::MAX`; applies to later steps |
| `keys` | integer | required | runtime | Rows the script touches, `k0` to `k<keys-1>`, at least 1 |
| `groups` | integer | required | runtime | Groups the rows fall into, `g0` to `g<groups-1>`, at least 1 |
| `label` | string | required | live | Label of every row; applies to later steps |
| `stream` | string, derived | the `out` stream | — | |

`drasi.bootstrap-provider/test-sequence` takes no configuration (`{}`).

### `drasi.continuous-model/test-keyed-total`

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `groupBy` | string | required | state | Input property naming an element's group |
| `sum` | string | required | state | Integer input property summed per group |
| `scale` | integer | required | state | Multiplies every summed value |
| `label` | string | required | live | Label of every output node; applies to later outputs |
| `tag` | string | `""` | runtime | Free text with no effect on results |
| `stream` | string, derived | the `out` stream | — | |
| `bootstrap`, `volatile`, `publication` | derived | | — | The stateful continuous model options DrasiLib fills ([Continuous Query](../continuous-models/query/CONFIGURATION.md#fields)) |
| `recovery` | `strict` or `autoReset` | `strict` | runtime | |
| `resetConfiguration` | boolean | `false` | runtime | |
| `outboxCapacity` | integer | `1` | runtime | |

### `drasi.continuous-model/test-map-filter`

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `modulus` | integer | required | live | Passes elements `k<n>` with `n mod modulus = remainder`, `1..=u32::MAX` |
| `remainder` | integer | required | live | See `modulus`, `0..=u32::MAX` |
| `scale` | integer | required | runtime | Multiplies the `value` property |
| `label` | string | required | runtime | Label of every output element |
| `stream` | string, derived | the `out` stream | — | |

### `drasi.reaction/test-recorder`, `drasi.reaction/test-delivery-recorder` and `drasi.reaction/test-results-view`

| Field | Type | Default | Change | Meaning |
|---|---|---|---|---|
| `journal` | string | none | runtime | File each record (for the view, each event) is also appended to, as one JSON line, before the input completes |
| `note` | string | `""` | live | Free text with no effect |
| `onPermanentFailure` | `stall` or `skip` | `stall` | runtime | What the graph does with an input the reaction can never accept ([delivery failures](../reactions/STANDARD.md#delivery-failures)) |

## Example

```yaml
sources:
  rows:
    kind: drasi.source/test-sequence
    bootstrap: {provider: rows-bootstrap}
    config: {seed: 7, keys: 10, groups: 3, label: Row}
bootstrapProviders:
  rows-bootstrap: {kind: drasi.bootstrap-provider/test-sequence}
continuousModels:
  totals:
    kind: drasi.continuous-model/test-keyed-total
    inputs: [rows]
    config: {groupBy: group, sum: value, scale: 1, label: Total}
reactions:
  seen:
    kind: drasi.reaction/test-recorder
    inputs: [totals]
```

## Capabilities

| Kind | Provides | May provide | Requires or may require |
|---|---|---|---|
| `drasi.source/test-sequence` | volatile output identity | `persistence`; durable output identity, `restartableOutput` and `replay` on its output | may require `stableComponentIds` |
| `drasi.continuous-model/test-keyed-total` | `startingState` on `out` | as every stateful continuous model | as every stateful continuous model |
| `drasi.continuous-model/test-map-filter` | volatile output identity | none | none |
| `drasi.reaction/test-recorder`, `drasi.reaction/test-results-view` | none | none | none |
| `drasi.reaction/test-delivery-recorder` | none | none | requires `exactlyOnceDelivery` of its input |

The sequence source declares the `source_admission` and `component_state`
services; with `admission` it admits each step to its journal. Every kind
supports in-place updates of its `live` fields.
