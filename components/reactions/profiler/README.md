# Profiler reaction

`drasi-reaction-profiler` provides `drasi.standard/profiler` as a
ComputationGraph reaction.

It reads profiling metadata from query envelopes, keeps a bounded sample
window, and periodically reports latency statistics. Inputs complete with
`Handled`; the reaction has no legacy reaction checkpoint or migration behavior.

Reports are `info` records with the `log` target `drasi.profiler`. Loaded as a
plugin library, the SDK's logging bridge forwards them to the host's logger, so
they appear wherever the host's other logs do (at the level the host enabled
when it loaded the library).

Configuration fields are `windowSize` (default `1000`), `reportIntervalMs`
(milliseconds between reports, default `60000`) and `onPermanentFailure` (default `stall`). An input without
query output metadata can never be profiled and fails permanently;
`onPermanentFailure: skip` counts and skips it instead of stalling the reaction.
See `components/reactions/REACTION-GUIDE.md` for the shared
delivery-failure model.

```sh
cargo build -p drasi-reaction-profiler --features dynamic-plugin
```
