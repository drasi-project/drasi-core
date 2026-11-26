# Native mock source: configuration

## `drasi.standard/mock`

Implementation `1`, configuration version `1`. Keys are lowerCamelCase at
every level; unknown keys, including snake_case spellings, are refused.

| Field | Type | Default | Range | Required | Update boundary |
|---|---|---|---|---|---|
| `stream` | string | — | nonempty stream identifier | yes | new component |
| `dataType` | object | `{"type": "generic"}` | see below | no | new component |
| `intervalMs` | integer | `5000` | `1..=86400000` | no | in place (Pause) |

`dataType` selects the generator with `type`:

| `type` | Further fields |
|---|---|
| `generic` | none |
| `counter` | none |
| `sensorReading` | `sensorCount` (integer, default `5`, `1..=100000`); `mesh` (boolean, default `false`) |

No field is secret. `configuration()` returns the complete configuration,
including defaults (for example `{"type": "sensorReading", "sensorCount": 5,
"mesh": false}`).

### Examples

```json
{"stream": "mock"}
```

Generic nodes every five seconds.

```json
{"stream": "counter", "dataType": {"type": "counter"}, "intervalMs": 100}
```

Counter nodes ten times a second.

```json
{
  "stream": "sensors",
  "dataType": {"type": "sensorReading", "sensorCount": 5, "mesh": true},
  "intervalMs": 1000
}
```

Five sensor nodes, then the `CONNECTED_TO` mesh, sensor updates and mesh
updates and rewiring. The `drasi-source-mock` configuration
`{"data_type": {"type": "sensor_reading", "sensor_count": 5, "mesh": true}, "interval_ms": 1000}`
corresponds to this one plus a `stream`.

### Wire format

The `out` port carries `GraphChangeCodec` envelopes, one change per
envelope, on `stream`, sequence 1, 2, ... per component object. See
[DESIGN.md](DESIGN.md#data-mapping) for labels, element IDs and properties.

### External prerequisites

None.

### Update rules

Only `intervalMs` changes in place: the Host pauses the source, applies the
new interval and resumes it; element IDs, inserted sensors and sequence
numbers are kept and the next tick is immediate. A stopped source also
accepts the update. Changing `stream` or `dataType` is unsupported; replace
the component.

### Removal and erase

The source owns no state. Removal with erase succeeds and repeats safely.

## `drasi.standard/mock-bootstrap`

Implementation `1`, configuration version `1`. The configuration is the empty
object `{}`; every key is refused. Connect the provider's `snapshot` output to
the mock source's bootstrap input (or to a query reading that one source).
Each bootstrap session emits ten `Bootstrap` nodes `bootstrap_1` …
`bootstrap_10` (`value` = sequence, `name` = element ID) in the source's
namespace and stream, unless the query's labels exclude `Bootstrap`.

## Test injection (`test-support`)

Build with `--features test-support` to inject changes:

- in the same library: `drasi_computation_source_mock::injection::injector(&id)`
  then `inject(change)`, which returns `false` when refused;
- through the control channel, including a loaded library:
  `Custom { kind: "drasi.mock.inject", payload: <SourceChange as JSON> }`;
  the handler fails when the change is refused.

Changes are accepted only while the source is started and not paused, with at
most 1024 waiting, and are emitted before generated changes.

## Operations runbook

| Symptom | Cause |
|---|---|
| Creation fails with an unknown field | A snake_case key (`interval_ms`, `data_type`, `sensor_count`) or an unsupported data type name such as `sensor_reading`; use the camelCase forms. |
| `mock intervalMs must be between 1 and 86400000` | `intervalMs` is 0 or too large. |
| No relations with `mesh: true` | Fewer than two sensors, or not every sensor has been inserted yet (the first `sensorCount` ticks). |
| `counter_1` appears again | The component was reconstructed; the source is volatile. |
| Injection is refused | The source is not started, is paused, or 1024 changes are waiting; or the library was built without `test-support`. |
