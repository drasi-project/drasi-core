# Survey: what an operator sees of the data

By `ob1`, 30 December 2026. Read-only. The tree is `trees/m27-try/drasi-core`. Nothing was built and no test was run.

Short names: `runner/` is `graph-runner/src/`, `lib/` is `lib/src/`, `contracts/` is `components/contracts/src/`,
`obs/` is `lib/src/observability/`. "The page" is `lib/spec/overhaul/call-sites.md`.
The example graph: `orders` is read by `big-orders` (a query) and `audit`; `email` reads `big-orders`.

## 1. In short

1. **20 series**: 18 of the framework and 2 that the query component emits itself. `drasi.component.up` and `.info` stay beside them.
2. **7 spans**: 6 of the framework and 1 that the query opens itself. The spans of the hooks and of a component's own work stay.
3. **15 of the 37 come back**: 7 of 10 series, 8 of 16 spans, 0 of 2 settings, 0 of 9 public names. Section 4 has a line for each of the others.
4. **Do not feed the series from `Observed`.** It is the record that the tests replay on the model. It is an unbounded queue, it is sent under
   the lock of the graph, it allocates, and it has no failure, refusal, late mark, lost place or time. `lib` does not set it today
   (`Running::new` in `controller/data_flow.rs` sets only `task_scope` and `clock`).
5. **Add one watcher to the runner's `Options`.** The runner calls it on the task that did the work, after the lock is open. One subscriber
   in `obs/` feeds every series and opens every span. With telemetry off there is no watcher: one test of an `Option` at each boundary.
6. **Nothing is added to the contract's `Record`.** The trace context and the time of the push go beside the record, in `Stored`
   (`runner/world.rs`), which no author sees.
7. The contract needs one new door: an author has no emitter in `Build` today.

## 2. The boundaries

"Event" says what the runner tells today: `O` is `Observed` (`runner/observed.rs`, tests only), `E` is `Event` (`runner/event.rs`, read by `lib`).

| Moment | The one owner | Event today, and what it carries | What is missing |
|---|---|---|---|
| A source pushes, accepted | `Side::push` (`side.rs`), then `World::push` (`world.rs`) | `O::Create`: source, Source Time, port and id of each record | the count and kinds of the changes, the time |
| A push refused | the same two functions: a transform or schema in `Side`; switch, state, port, position, second push and store in `World::push` | none; only the `PushError` that the author gets | everything |
| A step's push refused | `Side::check` (`side.rs`) | none; the author gets `DoesNotFit` | everything |
| A record sent on an OUT port | `World::outputs`, called by a push, a step's end and a notice | in `O::Create` and `O::Process` | the count of changes |
| The join takes a record | `World::next` (`world.rs`) | `O::Take`: connection, number | the late mark |
| A record is late (C5) | found in `World::next`; counted by `graph-flow` when the step ends (`lates`) | none; the count is `component(name).late` | a moment |
| A step begins | `Work::step` (`work.rs`) | none | everything |
| A step ends | `end_step` (`work.rs`), then `World::finish` | `O::Process`: connection, number, records sent | the time |
| A step's store commits | `Session::commit` (`session.rs`), called in `end_step` | none | everything |
| A step fails | `World::fails`, `tells_failure` | `E::Failed` with `Failure::Step`: the record and the error | the time |
| A transform of an IN port refuses | `Transforms::received` (`transforms.rs`), inside the step | as a failed step | nothing |
| A record passes without a step (B4: the starting data has it) | `World::next` | `O::Process` | a mark that no step ran |
| A reader is slow (S4) | `World::tells_who_is_behind` | `E::IsSlow`, once until it has caught up | nothing |
| A place is lost (S3) | `World::sent` for a full buffer; `World::data_stands_at` (`load.rs`) at a load | `E::Failed(LostItsPlace)` for one that works, `E::LostItsPlace` for one that does not; its next start fails again (G9) | one moment for one loss |
| A buffer resized (S8) | `World::resize` | `O::Resize` | nothing; the gauge shows it |
| A load begins | `World::begins_to_load` | `O::OpenStreams` | the time |
| A load goes on | `load_all`, `starting_step` (`work/load.rs`) | none | the count of changes |
| A load ends | `finish_load` | `O::FinishLoad` and `E::Ready` | the time; a load that is given up tells nothing |
| A load fails | the work of the load | `E::Failed` with `Failure::StartingData`: port, sender, error | nothing |
| Begins again (B6, B7) | `World::begins` | `O::Restart` | nothing |
| A notice is due (C10) | `sends_notice` (`world/notices.rs`) | `O::Create` of a hidden sender | a name of its own |
| A reaction's step | the same as every step | the same | the time since the push |
| Later: a write of the logged graph (L1 to L6) | not in the runner yet | none | comes with that stage |

Two traps:

- **A lost place is told twice** when the reader did not work: once at the loss, once when a start fails (G9). The counter is fed in `sent` and
  `data_stands_at` only.
- **`sent` in `component_metrics` begins at 0 again** with a new epoch (B7), and a `position` can move with no step when a reader starts at a new place.
  A counter of a scrape must only go up. So the counters are fed by the same step of the same code that moves the number, and they go on over a new
  epoch. Between two such moments the increase of both is the same. Section 6 has the test.

## 3. The catalogue

### 3.1 How a record's cost is counted

`.overhaul/reports/runner-speed.md` gives, on one thread, 1,340,000 records a second for one hop: about 750 ns a record, 4 takes of the lock and 18 allocations.
One atomic add is small beside that. A clock read is not free. So the runner reads the clock twice for a step (begin, end) and every series
that needs a time uses those two. These are my judgements, not measurements; step O8 measures them.

**Off**: every entry costs nothing but the test of the `Option`. **Basic** is what the tables give. A handle of each series is registered once,
when the component is wired, so no name and no label is looked up for a record.

"Component labels" are the five that exist: `instance_id`, `graph_id`, `component_id`, `component_role`, `component_kind` (`contracts/telemetry/catalogue.rs`).
The examples leave out `instance_id` and `graph_id`, write `C(email)` for the labels of a component, and use the form of a Prometheus scrape.

### 3.2 The series of the framework

| # | Name | Kind, unit | Labels beside the component's | Boundary | Cost of one record at basic |
|---|---|---|---|---|---|
| 1 | `drasi.component.inputs_processed` | counter, `{record}` | `port` | a step ends; a record passes without a step | one add |
| 2 | `drasi.component.outputs_emitted` | counter, `{record}` | `port` | a record sent | one add for a port |
| 3 | `drasi.component.changes_processed` | counter, `{change}` | `port`, `phase` (`steady`, `bootstrap`) | a step ends; a part of a load is stored | one add |
| 4 | `drasi.component.changes_emitted` | counter, `{change}` | `port`, `change_kind` (`add`, `update`, `delete`) | a record sent | one pass over the changes, up to three adds |
| 5 | `drasi.component.calls` | counter, `{call}` | `operation`; new values `step`, `load`, `commit` | each of the three ends | one add for each |
| 6 | `drasi.component.operation.duration` | histogram, `s` | `operation`, `outcome` | the same | two clock reads and one sample; two more reads with a commit |
| 7 | `drasi.errors` | counter, `{error}` | `operation`, `error_kind`; new value `too_slow` | `E::Failed` | nothing; one add for a failure |
| 8 | `drasi.component.pushes_refused` | counter, `{push}` | `port`, `reason` | a push refused | nothing; one add for a refusal |
| 9 | `drasi.component.late_records` | counter, `{record}` | none | a late record's step ends | nothing; one add for a late one |
| 10 | `drasi.component.restarts` | counter, `{restart}` | none | begins again | nothing |
| 11 | `drasi.component.notices` | counter, `{notice}` | none | a notice is due | nothing; one add for a notice |
| 12 | `drasi.component.activity` | gauge, `1` | `activity` | read once a second | nothing |
| 13 | `drasi.buffer.records` | gauge, `{record}` | `port` | read once a second | nothing |
| 14 | `drasi.buffer.size` | gauge, `{record}` | `port` | read once a second | nothing |
| 15 | `drasi.reader.behind` | gauge, `{record}` | `port`, `from_component_id`, `from_port` | read once a second | nothing |
| 16 | `drasi.reader.slow` | counter, `{event}` | as 15 | `E::IsSlow` | nothing |
| 17 | `drasi.reader.places_lost` | counter, `{event}` | as 15 | a place is lost | nothing |
| 18 | `drasi.pipeline.end_to_end.duration` | histogram, `s` | none | a reaction's step ends | one sample at a reaction; no clock of its own but one at a push |

One line of a scrape for each:

```text
 1 drasi_component_inputs_processed_total{C(big-orders),port="in"} 1042
 2 drasi_component_outputs_emitted_total{C(orders),port="out"} 1042
 3 drasi_component_changes_processed_total{C(big-orders),port="in",phase="bootstrap"} 50000
 4 drasi_component_changes_emitted_total{C(big-orders),port="out",change_kind="add"} 87
 5 drasi_component_calls_total{C(email),operation="step"} 87
 6 drasi_component_operation_duration_seconds_sum{C(email),operation="step",outcome="success"} 12.4
 7 drasi_errors_total{C(email),operation="step",error_kind="processing"} 1
 8 drasi_component_pushes_refused_total{C(orders),port="out",reason="does_not_fit"} 3
 9 drasi_component_late_records_total{C(big-orders)} 4
10 drasi_component_restarts_total{C(big-orders)} 1
11 drasi_component_notices_total{C(big-orders)} 12
12 drasi_component_activity{C(email),activity="processing"} 1
13 drasi_buffer_records{C(orders),port="out"} 310
14 drasi_buffer_size{C(orders),port="out"} 1000
15 drasi_reader_behind{C(audit),port="in",from_component_id="<id of orders>",from_port="out"} 310
16 drasi_reader_slow_total{C(audit),port="in",from_component_id="<id of orders>",from_port="out"} 2
17 drasi_reader_places_lost_total{C(audit),port="in",from_component_id="<id of orders>",from_port="out"} 1
18 drasi_pipeline_end_to_end_duration_seconds_sum{C(email)} 1.9
```

Notes:

- **Same numbers.** 1 and 2 are `inputs[].position` and `outputs[].sent`; 9 is `component(name).late`; 13 to 15 are `outputs[].held`, `outputs[].size`
  and `readers[].behind`. 12 is `readers[].activity`, with `switched_off` beside it. The gauges read the runner's own `ports_of` and `flow_of` (`runner/runner.rs`).
- **A gauge is sampled, a counter never.** The maintainers guide forbids a counter made from an inspection watch. Every counter here is fed at its boundary.
- **`reason`** has the variants of `PushError`: `switched_off`, `not_running`, `does_not_fit`, `no_such_port`, `wrong_position`, `not_storable`,
  `second_push`, `store`. `port` is `none` for `no_such_port`: the text of an author must not become a label.
- **`error_kind`** by `Failure`: `Run`, `Step`, `Panicked` are `processing`; `StartingData` is `dependency`; `Index`, `State` are `storage`;
  `LostItsPlace` is `too_slow`; `Runner` is `other`. Only `Failed` feeds it. So a reader that lost its place while it was stopped counts when it is started.
- **A notice** is a step (5, 6) and is in 11, and is not in 1. That is the rule of `component_metrics` today.
- **5 also counts a failed step, and each retry of it.** 1 counts a record once.
- **Series for a connection** (15 to 17) are as many as the connections of the graph. They end when the connection leaves.
- **The rate of a reader** has no series: a scrape makes it from 1. `readers[].records_per_second` stays for a sender and for the API.

### 3.3 What the query emits itself

The framework knows a step, its commit, its records and its changes. It does not know what of a step was evaluation, or how many rows the result has.

| # | Name | Kind, unit | Cost | Example |
|---|---|---|---|---|
| 19 | `drasi.plugin.drasi-continuous-model-query.evaluation.duration` | histogram, `s` | two clock reads and one sample | `..._evaluation_duration_seconds_sum{C(big-orders)} 0.8` |
| 20 | `drasi.plugin.drasi-continuous-model-query.live_results` | gauge, `{row}` | one store | `..._live_results{C(big-orders)} 412` |

The commit is the framework's to tell (`operation="commit"`): the runner makes it. The names are new, because the owner of the series is new.
Today the query component emits nothing on the contract (`continuous_query.rs`). Two things are in the way: `Build` (`contracts/contract/build.rs`) gives no emitter,
and `controller/launch.rs` binds the plugin telemetry with the fixed kind `"component"`, not with the kind of the component.

What an author writes (proposed):

```rust
fn build(settings: Settings, build: &Build) -> Result<Self> {
    let rows = build.metrics().gauge("live_results", MetricUnit::Rows, "Rows of the result")?;
```

### 3.4 The spans

One span for one step. The name goes by the role. A span costs nothing when off, one test when its trace is not sampled, and allocations when it is.

| Name | Begins and ends | Parent | Attributes | Detail |
|---|---|---|---|---|
| `source.publish` | `Side::push`, from the call to the answer | the context of the author's code, else a root | `port`, `change_count`, `outcome`, `reason` | basic |
| `query.process` | a step of a Continuous Query, commit included | the span that sent its record | `port`, `change_count`, `output_count`, `late`, `started_by` (`record`, `notice`), `outcome` | basic |
| `continuous_model.process` | a step of another continuous model | the same | the same | basic |
| `reaction.handle` | a step of a reaction | the same | the same | basic |
| `component.load` | from `begins_to_load` to the end, the failure or the giving up | a root | `change_count`, `outcome` | basic |
| `component.commit` | `Session::commit` | the step | `outcome` | debug |
| `query.evaluate` | the evaluation, opened by the query | the step | `row_count` | debug |

A trace of one order, as a viewer shows it:

```text
source.publish            orders      port=out change_count=1 outcome=success        0.02 ms
├─ query.process          big-orders  port=in  output_count=1 started_by=record      0.90 ms
│  ├─ query.evaluate      big-orders  row_count=1                                    0.30 ms
│  └─ reaction.handle     email       port=in  change_count=1                       41.00 ms
└─ reaction.handle        audit       port=in  change_count=1                        0.10 ms
```

`output_count` is 0 for an order that is not big, and the trace ends there. That answers "why did `email` get nothing".

**How the context travels.** Today it does not. `Record` (`contracts/contract/record.rs`) has an id, a port, changes, times, a schema and three marks, and no context.
Its id is the chain back to the source's change (C9), but the chain has no span in it. The parts that exist: `ExecutionContext` holds a W3C context,
`ExecutionScope` has `capture`, `with_w3c_headers` and `scope`, and `OpenTelemetryContextAdapter` (feature `otel-context`) makes a parent of it.

What to add: `Stored` in `runner/world.rs` gets the context of the span that sent it, or nothing. `World::outputs` puts it there: from the push, or from the step.
The next step's span is its child. `Record` stays as it is, so its equality, its id and what a store keeps do not change. A source that has a context
from outside wraps its push: `ExecutionScope::with_w3c_headers(..).scope(out.push(..))`.

- **Fan-out**: one parent, two children. **Join**: a step reads one record (C6), so it has one parent. No links are needed.
- **A record with many changes** is one span with `change_count`. A reaction that collects records over several steps links them itself with
  `WorkerTelemetry::reaction_batch`, which exists.
- **A notice and a load** begin a new trace. The change that made the notice can be days old.
- **Not sampled**: the decision of the push holds for all that follows. `Stored` then holds nothing.
- **A logged graph** does not store the context. After a crash a record begins a new trace.
- The runner has a scope for a component's whole work only (`TaskScope`). The span needs a scope around one step, so the watcher gives it.
  A commit can go on in a task of its own (`uncut` in `runner/session.rs`), so that scope must go with it.

### 3.5 The time from a source to the end of a reaction

From which time?

| Choice | What it tells | Price |
|---|---|---|
| A. Source Time of the change | includes the way from the outside system | wrong when two clocks differ; starting data has no useful Source Time; blames the graph for a delay outside it |
| **B. The moment the graph accepted the push** | what the graph itself needed | does not show a source that reads late: that is the source's to tell, with its own emitter |
| C. Both, as two series | both | twice the cost, and one of the two is often wrong |

**I recommend B.** It is the old meaning of the name (`docs/reference/telemetry.md`: from the source's publication to the successful handling), so the name stays, and it has only what is in the control of the framework.
It ends when the step of the reaction ends. What an outside system does later is the reaction's to tell.

- The accepted time is in `Stored`. A step copies the time of its record to what it sends.
- It is read from a clock that only goes up, never from Graph Time: that has a precision of 1 ms, and a host can stop it (`with_graph_clock`).
- **Fan-out**: one sample for each reaction that ends a step. `email` and `audit` each have their own series.
- **Join**: a step has one record that caused it. The time is that record's. The other side of a joined row was in the state already.
- **A record with many changes** is one sample. An order that `big-orders` does not pass on gives none.
- **A step that fails** gives none; the retry that succeeds gives one, with the wait in it. Starting data and notices give none.
- In a logged graph a record from before a crash gives none.

### 3.6 The five questions

| Question | Look at |
|---|---|
| Is data flowing? | 1 and 2 go up; 12 says what each component does; `up` |
| Where is it slow? | 6 with `operation="step"`; 13 near 14; 19 for a query |
| Who is behind, by how much? | 15 against 14; 16 before the loss, 17 after it |
| What was dropped or refused, and why? | 8 with `reason`; 17; 7; 9 |
| How long from a source to the end of a reaction? | 18; one trace shows where the time went |

## 4. What leaves

### 4.1 The 37 without a counterpart

| Entry | Answer |
|---|---|
| `drasi.queue.drops` | back as 17: a reader loses its place, no record is dropped for the others |
| `drasi.component.calls` and `.operation.duration` for the data | back as 5 and 6, with `step`, `load`, `commit` in place of the older operations |
| `drasi.errors` for a send and a commit | back as 7 |
| `drasi.query.engine.duration` | back as 19 |
| `drasi.query.commit.duration` | back as 6 with `operation="commit"` |
| `drasi.query.live_results` | back as 20 |
| `drasi.pipeline.end_to_end.duration` | back as 18, without the label `query_id`: the reaction is the component |
| `drasi.queue.depth_max` | no: 13 over time shows it, and 16 tells of a full buffer between two samples |
| `drasi.queue.blocked_enqueues` | no: a sender never waits for a reader (S3) |
| `drasi.query.outbox.entries` | no: there is no outbox |
| `source.publish`, `query.process`, `continuous_model.process`, `query.evaluate` | back with their names |
| `query.commit` | back as `component.commit`: every component with a store has one |
| `query.bootstrap`, `bootstrap.snapshot` | back as `component.load` |
| `component.scheduled` | back as the span of a step with `started_by=notice` |
| `pipe.send`, `pipe.acknowledge` | no: there is no pipe. A send is inside the step |
| `component.`, `query.`, `continuous_model.confirm_outputs` | no: nothing confirms an output. The step is one transaction (C6) |
| `query.prepare_input`, `query.prepare_output`, `query.finalize` | no: parts of the older transaction. They are inside `query.process` |
| `handledBranchLatency` | no: the profile turns the time on |
| `requirePluginQueryObservations` | no: there are no such observations |
| `default_log_level()`, `LogPolicy::max_level()`, `ComponentLogRegistry::log_level()`, `ComponentLogBinding` | no: details of the logging, no part of the data (three entries) |
| `GraphTelemetry::operation_filter()` | no: a host makes it from `TELEMETRY_TARGET` and `policy().allows_span` |
| `GraphTelemetry::handled_branch_diagnostics()` | no: no branch is followed any more; the time travels with the record |
| `QueueObservations`, `QueryTransactionScope` | no: the runner tells it, no author does |
| `BootstrapTrace`, `SnapshotRead` | no: the runner opens `component.load` |
| `WorkerTelemetry::reaction_input()`, `ReactionInput`, `ReactionWork::handled()` | no: 3 counts the changes of a reaction with no code of its author |

### 4.2 The others of the old catalogue

- `drasi.queue.depth` is now 13. `drasi.queue.edge_info` is now in the labels of 15.
- `drasi.source.events_dispatched` and `drasi.query.events_processed` are 2 and 1 of that component: one name for one thing.
- `drasi.query.results_emitted` and `drasi.reaction.results_processed` are 4 and 3.
- `reaction.handle_batch` goes: a step has one record. `reaction.process` and `.process_batch` stay for a component's own work.
- The series for skipped duplicates, gaps and recovery triggers: I found no code that ever recorded them. Take them out.

### 4.3 The settings under `instance.telemetry`

`handledBranchLatency` and `requirePluginQueryObservations` are already refused in a definition (`REMOVED_KEYS` in `contracts/definition/removed.rs`),
but `TelemetrySettings` in `contracts/telemetry.rs` still has both. They go there too. The text for the first key says today
"no time from a source to a reaction is measured". It must then say: "take it out: the profile turns it on".

| Key | On the new path |
|---|---|
| `profile` | as before; `basic` has all 20 series and 5 spans, `debug` adds the 2 others |
| `profile: persistence` | differently: the commit and the live rows were in it (`METRICS`). They are now at `basic`, so it has no entry of its own. O2 takes it out |
| `tracing`, `metrics`, `excludeMetrics`, `sampling` | as before, now also for the data |
| `traceDirectives` | as before; must be asked once for a component, not for each step (`begin_operation` in `obs/operations.rs` asks each time) |
| `linkLimits` | differently: only for `reaction.process_batch`. No span of the framework has links |
| `requireDistributedTracing` | as before |
| `requirePluginMetrics` | not confirmed for a component of the contract (section 8) |

## 5. Steps

| Step | What it does | Files | Size | After | Beside |
|---|---|---|---|---|---|
| **O1** | **The page**: the catalogue of section 3 as a section of the page, with the scrape, the trace and `build.metrics()`. The owner says yes. Step 8.6 goes into the plan | `call-sites.md`, `plan.md` | 150 lines | the owner's answers | all |
| O2 | The catalogue in the contracts: names, units (`{record}`, `{push}`, `{restart}`, `{notice}`), labels, `too_slow`; the old names, the two settings, `telemetry/handled_branch.rs` and `telemetry/query.rs` go | `contracts/telemetry*`, `contracts/definition/removed.rs` | 300 new, 1,000 gone | O1 | O3, O5 |
| O3 | The watcher: one trait in a new file `runner/watch.rs`, called after the lock is open, as `thrown_away` is in `shared.rs`; all boundaries of section 2 | **`runner/world.rs`**, `side.rs`, `work.rs`, `work/load.rs`, `world/notices.rs`, `shared.rs`, `runner.rs` | 450 | O1 | O2, O5 |
| O4 | The subscriber: series 1 to 11 and 16 to 17, handles made at the wiring | new `obs/flow.rs`; small in **`controller/data_flow.rs`** | 450 | O2, O3 | O5 |
| O5 | The door for an author: `Build::metrics()` with the kind of the component | `contracts/contract/build.rs`, `controller/launch.rs`, `obs/plugin_telemetry.rs` | 200 | O1 | O2, O3 |
| O6 | The gauges 12 to 15, once a second for a graph, in the subscriber | `obs/flow.rs` | 150 | O4 | O5, O7 |
| O7 | The query: series 19 and 20, `query.evaluate` | `components/continuous-models/query/src/` | 150 | O5 | O4, O6 |
| O8 | Measure: `benches/speed` off, basic, and with a trace of 1 %. A loss of more than 2 % when off is a fault | `benches/speed` | 100 | O4 | O6, O7 |
| O9 | The accepted time and the context in `Stored`; series 18; the spans of a push, a step, a load and a commit | **`runner/world.rs`**, `side.rs`, `work.rs`, `session.rs`, `obs/flow.rs`, `obs/operations.rs` | 500 | O4, O8 | O7 |
| O10 | Measure again. Correct the line in `lib/AGENTS.md` that forbids these series. Take out what nobody calls | `lib/AGENTS.md`, `obs/` | 100 | all | none |

- **`runner/world.rs`**: O3 and O9. **`controller/data_flow.rs`**: O4, a few lines. The other steps touch neither.
- O2 reaches the plugin SDK and the Host SDK: `components/host-sdk/src/plugins/telemetry.rs` reads a setting that goes. That crate is out of the build until stage 9.
- `docs/reference/telemetry.md` waits, as every document for people does.
- No model changes: a watcher changes no action of the flow.

## 6. Tests

All go through `DrasiLib` with the scripted components and `RecordingMetrics` (`lib/tests/support/metrics.rs`), except where a line says otherwise.
A helper `with_telemetry` on the test graph's host is enough: `TestGraph::from_yaml(..).with_host(..)` exists. Spans are collected as
`lib/tests/observability/asynchronous_observability.rs` does it.

| Test | Shows |
|---|---|
| `s7_the_counters_are_the_numbers_of_component_metrics` | 1, 2, 9, 13 to 15 equal the API's numbers after 100 orders |
| `b7_a_counter_goes_on_when_the_numbers_begin_again` | `sent` is 0 again, 2 is not |
| `c6_a_step_counts_its_record_its_changes_and_its_time` | 1, 3, 5, 6 for one order |
| `c6_a_query_counts_adds_updates_and_deletes` | 4, with the real query |
| `c6_a_failed_step_and_its_retry_are_two_calls_and_one_record` | 1, 5, 7 |
| `f3_a_refused_push_is_counted_with_its_reason` | 8, one case for each reason a test can reach |
| `c3_a_record_that_does_not_fit_the_schema_is_counted_at_its_port` | 8 at a source and at a step |
| `f3_an_unknown_port_is_no_label` | 8 has `port="none"` |
| `c5_a_late_record_is_counted_once` | 9 |
| `b7_a_component_that_begins_again_is_counted` | 10 |
| `c10_a_notice_is_a_step_and_no_input` | 11, 5, and 1 unchanged |
| `s7_the_activity_of_a_reader_is_a_gauge` | 12, with `hold_step` |
| `s8_a_resize_shows_in_the_gauge` | 14 |
| `s4_a_slow_reader_is_counted_once_until_it_catches_up` | 16 |
| `s3_a_lost_place_is_counted_once` | 17 |
| `g9_a_place_lost_while_stopped_is_counted_once` | 17 is 1 after the failed start; 7 is 1 |
| `b2_a_load_counts_its_changes_as_bootstrap` | 3 and 5 with `load` |
| `the_commit_of_a_query_has_its_time` | 6 with `commit`, real query |
| `the_query_tells_its_evaluation_and_its_rows` | 19, 20, real query |
| `the_time_from_orders_to_email_has_one_sample_for_a_record` | 18: fan-out, no sample for a small order, for starting data or a notice |
| `the_time_to_email_includes_the_wait_for_a_retry` | 18 |
| `one_trace_leads_from_a_push_to_each_reaction` | the tree of 3.4 |
| `a_push_takes_the_context_of_its_request` | `source.publish` is a child of W3C headers |
| `a_notice_and_a_load_begin_a_new_trace` | roots, `started_by`, `component.load` |
| `a_refused_push_ends_its_span_with_the_reason` | `source.publish` |
| `the_debug_profile_adds_the_commit_and_the_evaluation` | `component.commit`, `query.evaluate` |
| `a_push_that_is_not_sampled_opens_no_span` | no span in the whole graph |
| `nothing_is_registered_when_telemetry_is_off` | the recorder is empty |
| `a_recorder_that_asks_the_graph_does_not_hang` | a recorder that calls `progress_metrics`: no call under the lock |
| `a_metric_of_an_author_has_the_kind_of_its_component` | `Build::metrics()`, scripted component |

The largest risks:

1. **The cost for a record.** Two clock reads and several adds on a path of about 750 ns. Only O8 can say what it is.
2. **A call of the host's recorder or tracer under the lock of the graph**, or a failure and a lost place counted twice. The two tests above are for this.
3. **Other hands.** O3 and O9 need `runner/world.rs` while others write it, and O2 takes names from crates that are out of the build, so no compiler tells.

## 7. For the owner

**Q1. From when does the time to `email` count?** An order is placed at 10:00:00, `orders` reads it at 10:00:05, and `email` is done at 10:00:06.
A: 6 seconds, from the time of the order in the outside system. B: 1 second, from when the graph took it. C: both.
*I recommend B.* The 5 seconds are the source's to tell, and A is wrong when two clocks differ.

**Q2. Does every operator get that time, or only one who asks?** A: with the basic profile. B: only with the debug profile.
*I recommend A.* It is the first question an operator has. The price is one more clock read for a push. If O8 shows more than 2 %, I come back with the number.

**Q3. What does a trace show?** One order goes from `orders` to `big-orders` to `email`. A: one trace with all steps in it.
B: a trace for each step, with a link to the one before. *I recommend A.* One click shows where the time went.
Its price: an order with a hundred readers makes one large trace.

**Q4. How does a series name the sender?** `audit` is 310 behind `orders`. A: only the id of `orders`, and the dashboard joins it with `drasi.component.info` to get the name.
B: the id and the name in each series. *I recommend A.* It is how all series name a component today. With B a rename begins a new series.

## 8. What I could not confirm

- **Step 8.6 is not in the plan of this tree.** Stage 8 ends with 8.5. The page has no question 23 and no section on telemetry. The brief may mean newer texts.
- "Never derive counters from coalesced inspection watches" and "one owner per … boundary" are in `lib/docs/computation-graph-maintainers-guide.md`, not in `lib/AGENTS.md`.
- **All costs in section 3 are judgements.** I ran nothing. The speeds are from `.overhaul/reports/runner-speed.md`, which itself calls its runs on 4 threads noisy.
- I found where `requirePluginMetrics` is passed on (`obs/plugin_telemetry.rs`), but not what enforces it for a component of the contract.
- I did not confirm by a run that a metric emitter works in `build` or in a step of a component of the contract.
- The old meaning of `end_to_end` is from the reference; the code that fed it is deleted, so I did not see it.
- `end_step` commits whenever the step has a session, also when nothing was written. I did not check what such a commit costs in each store.
- The sizes of the steps are estimates from reading.
