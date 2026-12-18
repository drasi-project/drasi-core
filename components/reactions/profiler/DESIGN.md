# Profiler reaction: design

`drasi.reaction/profiler` measures how long changes take to cross the graph.
It reads the profiling timestamps a query stamps on its output, keeps the
latest samples and logs latency statistics at a fixed interval.
[CONFIGURATION.md](CONFIGURATION.md) lists its settings.

## Purpose and scope

The reaction is for performance work and demos. It accepts the standard
graph-change schema on `in`, but only a query's output carries profiling
metadata (`QueryChangeCodec::metadata`), so its inputs are queries. It keeps
everything in memory and owns nothing outside the Host.

| Piece | Location | Responsibility |
|---|---|---|
| `ProfilerReactionFactory` | `src/lib.rs` | Metadata, declaration, construction |
| `ProfilerReactionConfig` | `src/config.rs` | Fields, defaults and the published schema |
| `ProfilerReaction`, `Samples` | `src/component.rs` | Lifecycle, the sample window, the report worker |

## Samples and reports

For each input the reaction reads the query output metadata. When it carries
`ProfilingMetadata`, the reaction stamps its receive and completion times
(`timestamp_ns`) and adds the sample to a window of at most `windowSize`
samples; the oldest is dropped first. An input whose query did not profile
adds nothing.

Every `reportIntervalMs` the report worker logs, for each latency the
samples have (`source_to_query`, `query_processing`, `query_to_reaction`,
`reaction_processing`, `total`), one `info` record with the count, mean,
minimum, maximum and the 50th, 95th and 99th percentiles in nanoseconds, or a
"no profiling data" record when the window is empty. The worker runs outside
the component's telemetry scope, so each record names the component in its
text.

## Delivery profile

`Handled`: `handle` returns `Ok` once the sample is in the window. The window
is volatile: a restart starts with an empty window, and a redelivered input
adds its sample again.

## Failures

An input without query output metadata can never be profiled and fails
permanently (`DeliveryFailure::permanent`); `onPermanentFailure: skip` counts
and skips it instead of stalling the reaction. No other input fails. An input
on another port, or while the reaction is not started, is refused.

## Lifecycle

| Hook | Behaviour |
|---|---|
| `initialize` | Nothing: construction checked the configuration |
| `start` | Refuses a second Start; returns `Cancelled` when already cancelled; spawns the report worker in an `ActivationScope`. The first report follows one interval after Start |
| `pause` | `ActivationScope::pause`: the worker acknowledges at its gate and logs nothing until Resume; the Host calls no `handle` while paused |
| `resume` | Reopens the worker's gate |
| `stop` | `ActivationScope::stop`: closes the gate and joins the worker within the deadline; on expiry the worker is kept for the next Stop. The worker never fails, so Stop reports no earlier failure |
| `dispose` | Nothing: the samples are in memory, so `Erase` removes nothing |

## Management

The reaction declares no management. Every field is marked `runtime`: a
change rebuilds the reaction with an empty window.

## Observability

The reports are the reaction's output. It logs nothing else; the Host records
each delivery and failure.

## Limitations

- The window is in memory and lost at every restart.
- Percentiles are computed over the window at report time, not over all
  inputs.
