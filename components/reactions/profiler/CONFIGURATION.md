# Profiler reaction: configuration

`drasi-reaction-profiler` reads the profiling metadata of query output
envelopes, keeps a bounded window of samples, and periodically logs latency
statistics as `info` records with the target `drasi.profiler`. What it does
is in the [README](README.md); the checklist it meets is the
[reaction standard](../STANDARD.md).

## Kinds

| Kind | Implementation | Configuration version | Ports |
|---|---|---|---|
| `drasi.reaction/profiler` | `1` | `1` | `in` (`drasi.graph-change`) |

## Fields

One flat object; unknown keys are refused. Every field is marked `runtime`:
a change builds the reaction again
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)).

| Field | Type | Default | Meaning |
|---|---|---|---|
| `windowSize` | integer | `1000` | Samples kept for percentile reports, at least 1 |
| `reportIntervalMs` | integer | `60000` | Interval between reports, at least 1 |
| `onPermanentFailure` | `stall` or `skip` | `stall` | What the graph does with an input it can never profile, such as one without query output metadata ([delivery failures](../STANDARD.md#delivery-failures)) |

## Example

```yaml
sources:
  orders: {kind: drasi.source/sqlite-changes, config: {path: data/shop.db, tables: [Order]}}
continuousModels:
  late-orders:
    kind: drasi.continuous-model/query
    inputs: [orders]
    config: {query: "MATCH (o:Order) WHERE o.late RETURN o.id AS id"}
reactions:
  latency:
    kind: drasi.reaction/profiler
    inputs: [late-orders]
    config: {windowSize: 500, reportIntervalMs: 10000}
```

## Capabilities

| Kind | Provides | Requires | Updates |
|---|---|---|---|
| `drasi.reaction/profiler` | none | none | none in place |

Inputs complete as handled; the reaction keeps no checkpoint.
