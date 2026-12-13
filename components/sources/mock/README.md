# Mock source

`drasi-source-mock` provides `drasi.standard/mock` (implementation
`1`, configuration version `1`, plugin ABI 0.2) and its bootstrap provider
`drasi.standard/mock-bootstrap`. The source generates synthetic graph changes
on a timer until it is stopped; it is the counterpart of
`drasi-source-mock` for tests, demos and examples.

```sh
cargo build -p drasi-source-mock --features dynamic-plugin
```

Without `dynamic-plugin`, `drasi_source_mock::plugin()` registers
the same factories statically
(`drasi_host_sdk::plugins::PluginLibrary::from_definition`).

| `dataType.type` | Emits on its `out` port |
|---|---|
| `generic` (default) | Inserts `Generic` nodes `generic_1`, `generic_2`, ... with a random `value`, a fixed `message` and a `timestamp` |
| `counter` | Inserts `Counter` nodes `counter_1`, `counter_2`, ... with `value` 1, 2, ... and a `timestamp` |
| `sensorReading` | Inserts each `SensorReading` node `sensor_0` ... once, then updates it with new `temperature`/`humidity` readings; with `mesh`, also inserts, updates and rewires `CONNECTED_TO` relations between the sensors |

The source publishes the data schema of its data type. The bootstrap
provider, connected to the source's bootstrap input, emits ten deterministic
`Bootstrap` nodes in the source's namespace.

```json
{
  "stream": "sensors",
  "dataType": {"type": "sensorReading", "sensorCount": 5, "mesh": true},
  "intervalMs": 1000
}
```

This emits the five sensor nodes, one per second, then the mesh relations,
and from then on sensor updates, relation strength updates and rewired
chords.

`stream` is derived: a graph definition leaves it out and DrasiLib fills
it with the `out` port's stream; a host building the configuration by hand
supplies it, as the example does.

- **[DESIGN.md](DESIGN.md)**: generation model and data mapping, ordering,
  lifecycle, management, bootstrap, limitations and
  differences from `drasi-source-mock`.
- **[CONFIGURATION.md](CONFIGURATION.md)**: every field with defaults, ranges
  and update boundaries, examples and the bootstrap provider.

The mock source is volatile: it owns no state, and a new component object
starts its element IDs and sensors afresh.
