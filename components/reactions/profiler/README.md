# Profiler reaction

`drasi-reaction-profiler` provides `drasi.reaction/profiler` (implementation
`"1"`, configuration version `1`). It reads the profiling metadata of query
output envelopes, keeps a bounded window of samples, and periodically logs
latency statistics as `info` records with the `log` target `drasi.profiler`.
Each input completes (`Handled`) once its sample is taken; the reaction keeps
no checkpoint.

```sh
cargo build -p drasi-reaction-profiler --features dynamic-plugin
```

- **[DESIGN.md](DESIGN.md)**: samples, reports, the delivery profile,
  failures and the lifecycle.
- **[CONFIGURATION.md](CONFIGURATION.md)**: every field, its default and an
  example.

Loaded as a plugin library, the SDK's logging bridge forwards the reports to
the host's logger, so they appear wherever the host's other logs do, at the
level the host enabled when it loaded the library. The checklist the reaction
meets is the [reaction standard](../STANDARD.md).
