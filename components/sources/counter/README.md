# Volatile counter source

`drasi-source-counter` provides only `drasi.source/counter`
(implementation `"1"`, configuration `1`). Build its standalone plugin from the
workspace:

```sh
cargo build -p drasi-source-counter --features dynamic-plugin
```

The `out` port emits `GraphChangeCodec` envelopes. Without `dynamic-plugin`,
`drasi_source_counter::plugin()` registers the same factory statically
(`drasi_host_sdk::plugins::PluginLibrary::from_definition`).

- **[DESIGN.md](DESIGN.md)**: data mapping, numbering, the two pauses,
  lifecycle and management.
- **[CONFIGURATION.md](CONFIGURATION.md)**: every field, default and change
  mark, and an example.

This is a finite **volatile example**, not a persistent or replayable source.
Reconstruction resets its position. Dedicated `drasi.counter.pause` and
`drasi.counter.resume` custom controls take null payloads and remain serviceable
while data is pending. See the [counter contract](../../STANDARD-COMPONENTS.md#volatile-example-pipeline)
for sequencing and control boundaries.
