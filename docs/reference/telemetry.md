# Telemetry

DrasiLib emits three signals. **Logs** are on by default and are routed to the
component that wrote them. **Spans** and **metrics** are off by default; a
telemetry profile turns them on, and the host supplies the tracer, the metrics
recorder and any exporter. This page lists every span, metric and log target
by name. The developer guide teaches the setup in
[Observe and diagnose the application](../../lib/docs/developer-guide/README.md#observing-the-application)
and [Enable observability in your application](../../lib/docs/developer-guide/README.md#enable-observability-in-your-application).

The names are defined once in `drasi_contracts::telemetry` (`SPANS`,
`METRICS`, `metric_names`), re-exported as `drasi_lib::observability` and
`drasi_plugin_sdk::telemetry`.

## Profiles and settings

A profile selects which catalogue entries are collected. Each span and metric
below has a detail level.

| Profile | Detail levels collected |
|---|---|
| `off` (default) | None. Logging is unaffected. |
| `basic` | Basic |
| `debug` | Basic and Debug |
| `persistence` | Basic and Persistence (not Debug) |

Deferred entries are collected only when explicitly enabled
([`drasi.pipeline.end_to_end.duration`](#handled-branch-latency)).

The settings are `TelemetrySettings` in Rust (passed to
`DrasiLibBuilder::with_telemetry` through `TelemetryOptions`) and
`instance.telemetry` in a [graph definition](graph-definition.md). Settings the
host gives in `TelemetryOptions` win over the stored `instance.telemetry`.

| Definition key | Rust | Default | Meaning |
|---|---|---|---|
| `profile` | `TelemetrySettings::new(profile)` | `off` | The profile |
| `tracing` | `with_tracing(bool)` | `true` | Spans on within the profile |
| `metrics` | `with_metrics(bool)` | `true` | Metrics on within the profile |
| `excludeMetrics` | `exclude_metrics(substring)` | `[]` | Drops every metric whose name contains a substring. Literal, not a glob; an empty substring drops all. At most 64, each at most 256 bytes. |
| `sampling` | `with_sampling(RootSampling)` | `always` | `always`, `never` or a ratio from 0 to 1, for new root spans only; a child follows its parent. Metrics are never sampled. |
| `requireDistributedTracing` | `require_distributed_tracing()` | `false` | Refuses construction without a `TraceContextAdapter` |
| `requirePluginMetrics` | `require_plugin_metrics()` | `false` | Refuses a plugin without metric support; needs metrics on |
| `requirePluginQueryObservations` | `require_plugin_query_observations()` | `false` | Refuses a Continuous Query plugin without query observations; needs tracing or metrics on. Any continuous model may declare query instrumentation (`supports_query_instrumentation`) and report query observations; only a Continuous Query's missing ones are refused, or, when this is off and tracing or metrics are on, logged as a warning |
| `handledBranchLatency` | `with_handled_branch_latency(HandledBranchLimits)` | absent | Turns on [handled-branch latency](#handled-branch-latency); `maxRecords` 16,384, `maxBytes` 8 MiB |
| `traceDirectives` | `TelemetryOptions::with_trace_directives` | none | `EnvFilter` directives for the operation-span layer |
| `linkLimits` | `TelemetryOptions::with_trace_link_limits` | `maxLinks` 128, `maxBytes` 64 KiB | Bounds on the links one batch span carries |

`ResolvedTelemetry::allows_span(name)` and `allows_metric(name)` answer whether
a name is collected under the resolved settings.

`TelemetryOptions` (`TelemetryOptions::new(settings)`, or `From` a
`TelemetrySettings` or `TelemetryProfile`) carries what the host owns. None of
it enters a graph definition or a payload.

| Method | Supplies | Refused at `build` ("invalid telemetry settings") when |
|---|---|---|
| `with_metric_context(MetricRegistrationContext)` | The [registration context](#registration-limits) of the host's `metrics::Recorder` | Metrics are on and no context is given |
| `with_context_adapter(Arc<dyn TraceContextAdapter>)` | Trace context propagation | `requireDistributedTracing` is set and no adapter is given |
| `with_plugin_span_collector(PluginSpanCollector)` | Collection of [plugin spans](#spans) | — |
| `with_instance_id(id)` | The `instance_id` of a graph built without DrasiLib | Telemetry is on for such a graph without one; for a DrasiLib instance, an ID other than the instance's |
| `with_trace_directives(directives)` | `traceDirectives` | The directives do not parse |
| `with_trace_link_limits(TraceLinkLimits)` | `linkLimits` | — |

A factory reads its owning graph's resolved telemetry with
`ConstructionContext::telemetry()`.

## Spans

Operation spans have the target `drasi::telemetry`
(`drasi_lib::observability::TELEMETRY_TARGET`). Pass that target, filtered by
`allows_span`, to the layer that exports them.

Every operation span carries these fields, beside the span-specific ones in
the table:

| Field | Value |
|---|---|
| `instance_id`, `graph_id` | The DrasiLib instance and its graph |
| `component_id` | The component's UUID |
| `component_kind` | The factory kind (for example `drasi.continuous-model/arithmetic`); absent for a component built without a registered factory |
| `role` | The execution role |
| `generation` | The component generation |
| `operation` | The `operation` value of the [metric labels](#label-values) |
| `outcome` | `success`, `error` or `cancelled` |
| `error_kind` | The [`error_kind`](#label-values) of a failure |

| Span | Detail | Measures | Fields |
|---|---|---|---|
| `source.publish` | Basic | One publication attempt of available envelopes; excludes idle waiting in `next()` | `output_port`, `publication_mode`, `change_count` |
| `query.process` | Basic | One query transform or input-driven continuation, with evaluation and commit; excludes forwarding and reaction handling | `input_port`, `input_count`, `output_count` |
| `continuous_model.process` | Basic | One transform or continuation of any other continuous model | `input_port`, `input_count`, `output_count` |
| `component.process` | Basic | One transform of an unclassified component, or one bounded unit of service work | `input_port`, `input_count`, `output_count` |
| `reaction.handle` | Basic | One input handler call to its declared accepted or handled boundary | `input_port`, `input_count`, `change_count`, `completion` |
| `reaction.handle_batch` | Basic | One batch handler call; excludes batch collection | `input_port`, `input_count`, `change_count`, `completion`, `links_truncated` |
| `reaction.process` | Basic | Handling of one dequeued result by a reaction worker | `input_count`, `change_count`, `completion` |
| `reaction.process_batch` | Basic | Handling of one batch by a reaction worker; excludes collection | `input_count`, `change_count`, `completion`, `links_truncated` |
| `query.bootstrap` | Basic | One aggregate bootstrap run, linked to the start that began it; no span per row | `input_count`, `change_count` |
| `bootstrap.snapshot` | Basic | One bounded provider snapshot run within a bootstrap | `input_count`, `change_count` |
| `component.scheduled` | Basic | One unit of due work: `work_kind` `future_queue`, `input_replay` or `output_replay`; idle wake-ups make none | `work_kind`, `output_count` |
| `component.start` | Basic | One start call, with awaited initialization | — |
| `component.stop` | Basic | One stop call | — |
| `component.reconfigure` | Basic | One reconfiguration call, without the configuration | — |
| `control.apply` | Basic | One control request to its response boundary | — |
| `query.prepare_input` | Debug | Input decoding, progress and checkpoint checks and output-capacity reservation, waits included | — |
| `query.evaluate` | Debug | Evaluation only; excludes result hooks and commit, and never runs for output-only replay | `change_count`, `result_change_count` |
| `query.prepare_output` | Debug | Result projection, serialization and staging before commit, once per result batch | — |
| `query.commit` | Debug | One commit attempt | — |
| `query.finalize` | Debug | Post-commit bookkeeping and output-envelope preparation | — |
| `query.confirm_outputs` | Debug | A query's confirmation hook after its outputs are accepted downstream; not downstream completion | `output_count` |
| `continuous_model.confirm_outputs` | Debug | The same hook for any other continuous model | `output_count` |
| `component.confirm_outputs` | Debug | The same hook for an unclassified component | `output_count` |
| `pipe.send` | Debug | One acceptance attempt by a physical pipe, capacity wait included | `queue_id`, `output_port`, `acceptance` |
| `pipe.acknowledge` | Debug | One acknowledgement | `queue_id`, `input_port`, `handling_outcome` |

The query phase spans (`query.prepare_input` to `query.finalize`) do not add up
to `query.process`: scheduling and transaction work between them is not
spanned, and a phase can contain its own bookkeeping commit.

A batch span is a child of its inputs' parent when all inputs share one
context, and otherwise a new root linked to each distinct input context, up to
`linkLimits`; `links_truncated` reports a cut. Scheduled work starts new roots.

Spans a plugin records with `tracing` become children of the operation span
when the plugin's telemetry binding is enabled; a host collects them with
`TelemetryOptions::with_plugin_span_collector(PluginSpanCollector)`.

## Metrics

Metric names are dotted, start with `drasi.`, and carry no unit; units are
UCUM metadata (`MetricUnit::as_str`). The host appends identity labels:

| Scope | Labels |
|---|---|
| Component metric | `instance_id`, `graph_id`, `component_id`, `component_role`, `component_kind` |
| Graph metric (queues) | `instance_id`, `graph_id` |

`generation`, trace and span IDs, sequences and error messages are never metric
labels (`RESERVED_LABELS`).

| Metric | Kind | Unit | Detail | Labels | Meaning |
|---|---|---|---|---|---|
| `drasi.component.up` | Gauge | `1` | Basic | — | 1 after a successful start and readiness; 0 when stopped, failed or quiesced. Not affected by idleness. |
| `drasi.component.info` | Gauge | `1` | Basic | `component_name` | 1 for the component's current name; 0 for a name it no longer has |
| `drasi.component.calls` | Counter | `{call}` | Basic | `operation` | Operation invocations, including failures and cancellations |
| `drasi.component.inputs_processed` | Counter | `{envelope}` | Basic | `completion` | Input envelopes successfully processed at the declared boundary |
| `drasi.component.outputs_emitted` | Counter | `{envelope}` | Basic | — | Validated output envelopes before fan-out |
| `drasi.component.operation.duration` | Histogram | `s` | Basic | `operation`, `outcome` | Duration of each operation call |
| `drasi.source.events_dispatched` | Counter | `{envelope}` | Basic | `phase` | Envelopes accepted by every bound destination, counted once before fan-out |
| `drasi.query.events_processed` | Counter | `{envelope}` | Basic | `phase` | Completed input envelopes; none for output-only replay or duplicates |
| `drasi.query.results_emitted` | Counter | `{change}` | Basic | `change_kind` | Newly published result-row changes; replay is not counted |
| `drasi.query.engine.duration` | Histogram | `s` | Basic | `phase` | Each evaluation attempt; excludes hooks, commit and output-only replay |
| `drasi.reaction.results_processed` | Counter | `{change}` | Basic | `query_id` | Result-row changes (not `Noop`) a reaction handled |
| `drasi.queue.depth` | Gauge | `{delivery}` | Basic | `queue_id` | Pending deliveries of one physical queue; absent where the queue cannot report it |
| `drasi.queue.depth_max` | Gauge | `{delivery}` | Basic | `queue_id` | Peak pending deliveries of the binding |
| `drasi.queue.blocked_enqueues` | Counter | `{enqueue}` | Basic | `queue_id` | Enqueue attempts that blocked |
| `drasi.queue.drops` | Counter | `{delivery}` | Basic | `queue_id` | Deliveries the queue discarded |
| `drasi.queue.edge_info` | Gauge | `1` | Basic | `queue_id`, `from_component_id`, `to_component_id` | 1 for each graph edge bound to the queue; 0 once the edge or binding is gone |
| `drasi.errors` | Counter | `{error}` | Basic | `error_kind` | Failed operations, once per failure |
| `drasi.query.commit.duration` | Histogram | `s` | Persistence | `phase`, `outcome` | Each query commit attempt, bootstrap and replay bookkeeping commits included |
| `drasi.query.outbox.entries` | Gauge | `{entry}` | Persistence | — | Retained output entries of the query |
| `drasi.query.live_results` | Gauge | `{row}` | Persistence | — | Live result rows of the query |
| `drasi.pipeline.end_to_end.duration` | Histogram | `s` | Deferred | `query_id`, `phase` | [Handled-branch latency](#handled-branch-latency) |

The catalogue also defines `drasi.reaction.dedup_skips`,
`drasi.reaction.gaps_detected` and `drasi.reaction.recovery_triggers`
(Persistence, label `query_id`; the last also `policy`), but no code records
them.

A queue series belongs to one physical queue, so a queue shared by several
edges or a multicast has one series; `drasi.queue.edge_info` maps it to its
edges. For a retained (QoS) queue, depth counts records still owed to at least
one subscriber, including delivered but unacknowledged ones. Queue gauges reset
when their binding ends.

### Label values

| Label | Values |
|---|---|
| `component_role` | `source`, `bootstrapProvider`, `continuousModel`, `reaction`, `service`; queries use `continuousModel` |
| `component_kind` | The implementation kind (`<publisher>.<role>/<name>`), or `none` for a component constructed without a factory |
| `phase` | `bootstrap`, `steady` |
| `change_kind` | `add`, `update`, `delete` |
| `outcome` | `success`, `error`, `cancelled` |
| `completion` | `accepted`, `handled`, `transformed` |
| `operation` | `next`, `publish`, `transform`, `continue_transform`, `handle`, `handle_batch`, `scheduled`, `start`, `stop`, `reconfigure`, `run`, `confirm_outputs`, `acknowledge`, `reaction`, `reaction_batch`, `service_work` |
| `error_kind` | `configuration`, `dependency`, `processing`, `storage`, `transport`, `timeout`, `cancelled`, `other` |
| `policy` | `strict`, `autoReset`, `autoSkipGap`: the values `drasi.reaction.recovery_triggers` accepts; nothing records that metric |

### Plugin metrics

A plugin registers its own metrics through `ScopedMetricEmitter`
(`ConstructionContext::plugin_metrics(kind)` in process,
`ScopedMetricEmitter::current()` in a bound plugin factory). Its name is:

```text
drasi.plugin.<namespace>.<leaf>
```

`<namespace>` is the factory kind with ASCII letters lowercased and every
character other than a letter, digit, `-` or `_` replaced by `-`
(`drasi.source/http` gives `drasi-source-http`). `<leaf>`
starts with a lowercase letter and uses lowercase letters, digits, `_`, `-`
and `.`. The labels are the component labels, `plugin_kind`, and the plugin's
own labels, which may not use a reserved name. No plugin in this repository
registers one.

A counter keeps its host total across component replacement: `increment(d)`
adds `d`, and `absolute(v)` adds only what exceeds the binding's own total. A
plugin gauge starts at zero and resets when its binding retires.

### Registration limits

One `MetricRegistrationContext` is shared by every graph that writes to the
same recorder. A name keeps one kind, unit and label set for the recorder's
lifetime. `RegistrationLimits::default()`:

| Limit | Default |
|---|---|
| Name | 256 bytes |
| Description | 1,024 bytes |
| Labels per metric, identity included | 16 |
| Label key | 64 bytes |
| Label value | 1,024 bytes |
| Metric definitions | 1,024 |
| Series | 16,384 |

The `metrics` facade has no annotated units, so a count is described to the
recorder as `Unit::Count` and a duration as `Unit::Seconds`; an exporter that
writes UCUM units reads `MetricRegistrationState::unit(name)`.

### Handled-branch latency

`drasi.pipeline.end_to_end.duration` records, for each reaction and each query
output it fully handles, the time from the source's publication of a fresh
envelope to the reaction's successful handling. It needs
`handledBranchLatency` and a profile other than `off`; metric exclusions and
`metrics: false` still win. Only `phase` `steady` is recorded: bootstrap,
scheduled work and replay without the original timing make no sample, and
neither do failed, dropped or accept-only handling. A reaction that forwards
into the graph returns `false` from `observes_handled_branch_latency()`.

Tracking is bounded by `HandledBranchLimits` (`maxRecords`, `maxBytes`); when
full, new envelopes are not timed and business data is unaffected.
`GraphTelemetry::handled_branch_diagnostics()` reports the charges, completions,
rejections and coverage gaps.

### Metric snapshots

These are read through the DrasiLib API, not the recorder, and are available
with telemetry off.

| Method | Returns |
|---|---|
| `get_continuous_model_output_metrics_by_name` / `_by_id` | `ContinuousModelOutputMetricsSnapshot`: `outbox_size`, `outbox_earliest_seq`, `outbox_latest_seq`, `result_seq_advances`, `live_results_count`, `outer_transaction_duration_ns_last`, `outer_transaction_duration_ns_max` |
| `continuous_model_progress_metrics` | One `ContinuousModelProgressMetricsSnapshot` per ready continuous model: `component_id`, `component_generation`, `component_operation`, `output_generation`, `config_hash`, `persistent`, `input_sequences`, `output_sequence` |

## Logs

Logging is independent of the profile. `DrasiLib::builder().build()` sets up
the process's default logging unless the host supplies a composed
`ComponentLogRuntime` with `with_component_logging`. The default policy is
`RUST_LOG`, or `info` when it is unset.

A record made inside a component's task is routed to that component: each
component runs in a `graph_component` span carrying `instance_id`,
`component_id`, `component_role` and `generation`, and the log layer keeps the
record for the component. Read them with `subscribe_source_logs_by_name`,
`subscribe_continuous_model_logs_by_name` and `subscribe_reaction_logs_by_name`
(and the `_by_id` forms), or with `subscribe_component_logs_by_name` and
`subscribe_component_logs_by_id`, which take the component's `ComponentRole`
(a Continuous Query's is `ContinuousModel`) and refuse another role. Each
returns the recent history and a live receiver.

| `LogMessage` field | Meaning |
|---|---|
| `timestamp` | When the record was made |
| `level` | `Trace`, `Debug`, `Info`, `Warn`, `Error` |
| `message` | The text |
| `instance_id` | The owning DrasiLib instance |
| `component_id` | The component's UUID |
| `role` | The component's `ComponentRole`; a Continuous Query uses `ContinuousModel` |
| `metadata` | `LogMetadata`, for a record a plugin library forwards: `graph_id`, `plugin_kind`, `generation`, `target`, `attributes`, `context` (its trace context) |

| Limit | Default |
|---|---|
| Records kept per component (`DEFAULT_MAX_LOGS_PER_COMPONENT`) | 100 |
| Live channel per component (`DEFAULT_LOG_CHANNEL_CAPACITY`) | 256 |
| Capture queue of a `ComponentLogRuntime` (`DEFAULT_CAPTURE_CAPACITY`) | 10,000 |

`ComponentLogRuntime::losses()` counts records lost to a full or closed capture
queue.

The logging API is in `drasi_lib::observability`:

| Item | Does |
|---|---|
| `init_default_subscriber()` | Installs the process's default logging service, or returns it if installed, as `build` does. Call it first when constructor-time logs matter. Fails with `LoggerConflict` or `SubscriberConflict` when another global logger or subscriber exists, and with `Closed` after the default service has shut down |
| `init_component_logging()`, `ComponentLogRuntime::new(LogPolicy::new(directives)?)` | Create capture without installing anything global: add `layer()` to the host's subscriber, set up its `log` bridge, and pass the runtime to `with_component_logging` |
| `ComponentLogRuntime::flush()` | Waits for records already accepted |
| `ComponentLogRuntime::shutdown(timeout)` | Closes capture, drains accepted records and joins the worker; retry after a timeout. Await it after every instance using the runtime has shut down |
| `get_or_init_global_registry()` | The process-wide log registry; installs nothing |
| `default_log_level()` | The default service's maximum level, if installed |

Logs are not a durable audit record.

### Log targets

Drasi crates log under their module paths (for example
`drasi_lib::lib_core`), and these named targets:

| Target | Level | Written by | Meaning |
|---|---|---|---|
| `drasi::telemetry` | warn | DrasiLib, `drasi_contracts::telemetry` | The [operation spans](#spans), and one warning: "Ignoring malformed incoming trace context; starting a fresh trace: …" for malformed incoming W3C trace headers |
| `drasi::telemetry_loss` | warn | Telemetry bindings | `Telemetry records rejected: reason=<reason>, total=<n>`, at most once a second per reason. Reasons: `full`, `invalid`, `closed`, `shutdown_timeout`, `capture`, `metric`, `unattributed`, `exporter`. `PluginSpanCollector::losses()` returns the counts. |
| `drasi::providers` | debug | Host SDK | Secret-store, identity-provider and state-store operations; never resolved values |
| `drasi_plugin` (`PLUGIN_LOG_TARGET`) | — | — | Excluded from component routing |
| `drasi.log` | per record | Log reaction (`drasi.reaction/log`) | The default target of the reaction's output lines; its `target` setting replaces it |
| `drasi.profiler` | info | Profiler reaction | Profiling reports, one line per statistic, prefixed `[<component>]` |

A plugin library logs through the `log` facade. A record it writes while one
of its components runs, inside that component's telemetry scope (which covers
the workers it starts with `ActivationScope::spawn`), goes only to that
component's log history in DrasiLib (`subscribe_*_logs_*`, with
`LogMetadata`); it is not written to the host's subscriber or logger, or to
standard error. Records written outside any component's scope reach the
host's logger. The policy applied to plugin records supports target and level
directives only; a policy with span or field directives is refused for plugin
records. A plugin record is filtered by its own target, normally its module
path: a `log` record that reaches the plugin's capture through the `tracing`
bridge keeps its `log.target` rather than the bridge's `log`, so a directive
such as `drasi_source_counter=info` selects it.

## Trace context

A trace context travels with each envelope through inputs, outputs, pipes,
batches and admission, but is never stored: replay after a restart starts new
traces. It holds a trace ID, span ID, flags and bounded W3C trace state.
Supply a `TraceContextAdapter` with `TelemetryOptions::with_context_adapter`;
the `otel-context` feature provides `OpenTelemetryContextAdapter`,
`OpenTelemetrySpanProcessor` and the `TelemetrySampler` that applies `sampling`
to new roots. The host installs its own subscriber, tracer provider and
exporter; Drasi installs none.

In Rust:

| Item | Carries or reports |
|---|---|
| `InputEnvelope`, `OutputEnvelope` (`execution_context`, `with_execution_context`) | The context of one envelope; `OutputEnvelope::with_current_context()` takes the current one |
| `EnvelopeSender::send_message`, `send_messages` | Envelopes with their context; `send` and `send_batch` send none |
| `Delivery::into_parts()` | `(envelope, execution_context, acknowledgement)`; dropping the acknowledgement does not acknowledge |
| `ExecutionScope::capture()`, `ExecutionScope::in_scope` | The current scope, for spawned work and blocking closures |
| `spawn_owned_component_worker`, `spawn_owned_scoped_worker`, `spawn_owned_scoped_blocking_worker` (`drasi_lib::workers`) | Owned workers; the component worker drops the starting operation's parent, the scoped ones keep it |
| `WorkerTelemetry::capture()` | Operation telemetry for a component's own worker: `reaction_work`, `service_work` |
| `BootstrapTrace::current()`, `start()` | The bootstrap span of a provider's snapshot; call `start` just before the snapshot, never for replay |
| `PipeControl::observations()`, `RetainedEnvelopeStore::observations()` | A custom pipe's or store's [queue metrics](#metrics); `None` leaves them absent |

The rustdoc of `drasi_lib::observability` describes each type; see
[API entry points](api.md).
