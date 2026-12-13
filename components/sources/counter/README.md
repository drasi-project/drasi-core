# Volatile counter source

`drasi-source-counter` provides only `drasi.standard/counter`
(implementation `"1"`, configuration `1`). Build its standalone plugin from the
workspace:

```sh
cargo build -p drasi-source-counter --features dynamic-plugin
```

The `out` port emits `GraphChangeCodec` envelopes. Every field, default and
an example are in [CONFIGURATION.md](CONFIGURATION.md).

This is a finite **volatile example**, not a persistent or replayable source.
Reconstruction resets its position. Dedicated `drasi.counter.pause` and
`drasi.counter.resume` custom controls take null payloads and remain serviceable
while data is pending. See the [counter contract](../../STANDARD-COMPONENTS.md#volatile-example-pipeline)
for sequencing and control boundaries.
