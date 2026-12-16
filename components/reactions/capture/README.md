# File capture reaction

`drasi-reaction-capture` provides `drasi.reaction/capture` (implementation
`"1"`, configuration version `1`). It writes each input envelope it receives on
its `in` port as one complete `EnvelopeCodec` JSON frame per line to a file.
An input completes (`Handled`) once its frame is written and flushed, not
synced to disk; a replay can append duplicates.

```sh
cargo build -p drasi-reaction-capture --features dynamic-plugin
```

- **[DESIGN.md](DESIGN.md)**: the file format, the delivery profile, partial
  frame repair, failures and the lifecycle.
- **[CONFIGURATION.md](CONFIGURATION.md)**: every field, its default and an
  example.

The reaction is part of the
[volatile example pipeline](../../STANDARD-COMPONENTS.md#volatile-example-pipeline);
the checklist it meets is the [reaction standard](../STANDARD.md).
