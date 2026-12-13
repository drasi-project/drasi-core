# Volatile counter source

`drasi-source-counter` provides only `drasi.standard/counter`
(implementation `"1"`, configuration `1`). Build its standalone plugin from the
workspace:

```sh
cargo build -p drasi-source-counter --features dynamic-plugin
```

The `out` port emits `GraphChangeCodec` envelopes. The output `stream` is derived:
in a graph definition DrasiLib fills it with the `out` port's stream
(`<component id>/out` unless the definition's `streams` field names one) and
refuses a definition that writes it; a host building the configuration by hand
supplies it. Defaults are `count=10`, `start=0`, `step=1`, `intervalMs=0`, `paused=false`.
Counts must be nonnegative and the configured integer range must not overflow.

This is a finite **volatile example**, not a persistent or replayable source.
Reconstruction resets its position. Dedicated `drasi.counter.pause` and
`drasi.counter.resume` custom controls take null payloads and remain serviceable
while data is pending. See the [counter contract](../../STANDARD-COMPONENTS.md#volatile-example-pipeline)
for sequencing and control boundaries.
