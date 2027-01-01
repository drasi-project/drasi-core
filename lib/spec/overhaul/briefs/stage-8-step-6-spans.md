# Stage 8, step 6, `spans`: one trace from a push to each reaction

STEP 8.6-spans (the third part of O9 of the plan, and the span of O7): the seven spans of the page, with their parents,
their attributes and their sampling.

First read Part A of `stage-8-step-6-catalogue.md` ("the common part"). This step comes after `trace`, and after `query`
for the span of the evaluation. **120 minutes.**

## Read first

- "The spans" on the page, and choice 55: one trace leads from a push to each reaction; a notice and a load begin a new
  one; what is not sampled opens nothing.
- `begin_operation`, `operation_span` and `OperationObservation` in `lib/src/observability/operations.rs`: the way in
  which a span gets its parent, its sampling and its scope today. `TraceContextAdapter` in the contracts.
- What `trace` made of `graph-runner/src/watch.rs`.

## The tree that must be true

One big order, at the basic profile; `query.evaluate` is there with the debug profile only.

```text
source.publish            orders      port=out change_count=1 outcome=success
├─ query.process          big-orders  port=in  output_count=1 started_by=record
│  ├─ query.evaluate      big-orders  row_count=1
│  └─ reaction.handle     email       port=in  change_count=1
└─ reaction.handle        audit       port=in  change_count=1
```

## Tasks

1. **The watcher opens the spans** (a file beside `flow.rs`, for example `lib/src/observability/flow/spans.rs`).

   | Work | Span | Parent |
   |---|---|---|
   | a push | `source.publish` | the context of the code that pushes; without one it is a root |
   | a step | `query.process` for a Continuous Query, `continuous_model.process` for another model, `reaction.handle` for a reaction | the trace of the record; a notice begins a root |
   | a load | `component.load` | a root |
   | the commit of a step, at debug | `component.commit` | the step |

   - The name, the identity and the question whether the profile and the directives allow a span are settled once, when
     the watcher is asked about the component. Today `begin_operation` asks for each operation: that is too much for a
     record.
   - The attributes are those of the page. `change_count` of a step is that of its record, `output_count` how many
     records it sent, and 0 when the order is not big.
   - `TraceContext` is what a record carries: the ids and the mark of the sampling, and not the span. A span that a
     record holds would stay open until the last reader has it.
2. **Sampling.** A push without a parent is decided by `sampling` of the settings, or by the host's own sampler when
   there is an adapter: then the span says whether it is sampled (`span_context`). A push that is not sampled gives
   `NotSampled`, and nothing in the graph asks again. A step takes the decision of its record. A notice and a load
   decide for themselves.
3. **The scope.** The code of a component runs in the span and in the execution context of its step, so a span that an
   author opens, and the context that a reaction sends to `email`'s outside system, belong to it. An author's log line
   has the trace of the step too, as it has the one of `run` today (`task_scope`).
4. **`query.evaluate`**: the query opens it around the evaluations of one step, one span for a step, with `row_count`.
   Its crate needs `tracing`. It is at debug, and with no step that is followed it costs one look.
5. **With metrics off and traces on, and the other way round**, each works alone.
6. **The bench.** `flow_speed` gets the case "metrics and one trace in 100", and "traces on, nothing sampled".
7. **Trace directives that are too long** (found in `author`, by reading). `resolve` accepts a text of more than 4,096
   bytes, and then no component can be built, because the settings of its telemetry do not fit
   (`MAX_TELEMETRY_TEXT_BYTES`). A setting that cannot work is refused when the instance is built, and the error names the
   setting and the limit. Look for the other texts of the settings that go to a component: each of them the same way.

You may change: `lib/src/observability/` (not `worker.rs`), `lib/src/observability.rs`,
`components/continuous-models/query/src/continuous_query.rs` and its `Cargo.toml` (the one dependency),
`lib/benches/flow_speed/`, `lib/tests/observability/`. Not the runner: if the step needs something there, that is a
fault of `trace`, so stop and say what. Not `controller/`, no model and no rules page. No new public name.

## Tests

In a new file `lib/tests/observability/data_flow_spans.rs`. The parents are seen through a small adapter of the test,
which gives each span the next number as its id and writes down the parent that it gets:
`an_operation_span_replaces_the_trace_of_its_parent` in `operations/tests.rs` has such a one. So no OpenTelemetry is
needed, and no other variant of `drasi-lib` is built for it.

| Test | Shows |
|---|---|
| `one_trace_leads_from_a_push_to_each_reaction` | the tree above, and for a small order only `query.process` with `output_count=0` and the one of `audit` |
| `a_push_takes_the_context_of_its_request` | `orders` pushes inside a scope with W3C headers: `source.publish` is the child of them |
| `a_notice_and_a_load_begin_a_new_trace` | two roots, `started_by=notice`, and `component.load` with its `change_count` |
| `a_refused_push_ends_its_span_with_the_reason` | the switch of `orders` is off: `outcome=error`, `reason=switched_off` |
| `the_debug_profile_adds_the_commit_and_the_evaluation` | the real query, and at basic neither of the two |
| `a_push_that_is_not_sampled_opens_no_span` | sampling 0: 100 orders reach `email`, and no span is open or ended |
| `a_failed_step_and_its_retry_are_two_spans_of_one_trace` (new) | both are children of the same push |

One of them, `one_trace_leads_from_a_push_to_each_reaction`, runs once more with the real adapter, in
`asynchronous_observability.rs`, which is only built with the feature `otel-context`.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `while-you-work` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -E 'binary(observability)'` | all pass |
| `query-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -p drasi-continuous-model-query -E 'package(drasi-continuous-model-query)'`, once: task 4 changes the crate. It is the selection of the step `query` | all pass |
| `otel-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --features drasi-lib/otel-context -E 'binary(observability) or test(otel_context)'`, once, at the end. One more variant of `drasi-lib` and the contracts: nothing else shows that the real adapter sees the tree | all pass |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast`, once, at the end | all pass |
| `speed` | `flow_speed`, in turns, five times each: with metrics alone, with one trace in 100, and with traces on and nothing sampled | the numbers. "Nothing sampled" at most 2 in 100 slower than metrics alone |
| `new-tests` | the seven, 20 times | 0 failed |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |
