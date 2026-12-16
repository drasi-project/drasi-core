# Capture reaction: configuration

`drasi-reaction-capture` writes one complete `EnvelopeCodec` JSON frame per
line to a file. An input is handled when the write and flush complete; that
is not fsync durability, and a replay can append duplicates. How it works is
in [DESIGN.md](DESIGN.md); the checklist it meets is the
[reaction standard](../STANDARD.md).

## Kinds

| Kind | Implementation | Configuration version | Ports |
|---|---|---|---|
| `drasi.reaction/capture` | `1` | `1` | `in` (`drasi.graph-change`) |

## Fields

One flat object; unknown keys are refused. Every field is marked `runtime`:
a change builds the reaction again
([change marks](../../../docs/reference/capabilities.md#fingerprints-and-change-marks)).

| Field | Type | Default | Meaning |
|---|---|---|---|
| `path` | string | required | Output file. Nonempty; its parent directory must exist |
| `append` | boolean | `false` | Append to the file instead of truncating it at start. A trailing partial line from an earlier process is removed first |
| `onPermanentFailure` | `stall` or `skip` | `stall` | What the graph does with an input the destination can never accept ([delivery failures](../STANDARD.md#delivery-failures)) |

## Example

```yaml
sources:
  ticks: {kind: drasi.source/counter, config: {count: 10}}
reactions:
  capture:
    kind: drasi.reaction/capture
    inputs: [ticks]
    config: {path: out/ticks.jsonl}
```

## Capabilities

| Kind | Provides | Requires | Updates |
|---|---|---|---|
| `drasi.reaction/capture` | none | none | none in place |

The reaction owns no state: removal (`Erase`) leaves the file in place.
