# Stage 8, step 6, `counters`: the series of records, steps, failures and refused pushes

STEP 8.6-counters (O4 of the plan): `drasi-lib` gives the runner a watcher when metrics are on, and the series 1 to 11,
16 and 17 of the page count what it hears.

First read Part A of `stage-8-step-6-catalogue.md` ("the common part"). This step comes after `catalogue` and `moments`.
**120 minutes.** When the time ends before the tests do, stop after a test that is green and say which ones are left.

## Read first

- The page, its two tables and the points below them; choice 55.
- What `moments` made of `graph-runner/src/watch.rs`.
- `GraphTelemetry::component` and `register` in `lib/src/observability/telemetry.rs`; `ComponentObservations::new` in
  `operations.rs` beside it, which registers the series of the lifecycle; `sync_component_names` in
  `lib/src/graph/engine.rs`, which makes the labels of a component.
- `struct Running`, `Running::options`, `deliver`, `follow_graph` and `DataFlow::follow` in `controller/data_flow.rs`;
  `tries` and `makes_the_logged_runner` in `controller/data_flow/logged.rs`. The common part has their lines.

Today (read) `Running::options` gives the runner a scope for each task and a clock, and no watcher.

## Tasks

0. **First, a fault of the runner and four sentences** (the review of `moments`; the primary commits this task by itself,
   so stop after it and report).
   - *A place can name another port in a logged graph* (C2; read, not run; older than `moments`). `big-orders` declares
     `out` and then `more`, with equal buffers, and was never built. In a new process it has no plan at first: the flow has
     its ports in the order of the log, by name, so `more` is 0 and `out` is 1, and `email` reads 1. Its plan comes
     (`goes_on_with` in `world/without_a_plan.rs` puts the form in that order). Then `replan` with another transform goes
     through `takes` (`world/replan.rs`), which uses the order of the plan: now `World::port("out")` is 0, an order that is
     pushed to `out` lands in the buffer of `more`, and `email` gets nothing. Bring the form into the order of the node
     there too, with a test for a component that was never built. No host calls `replan` yet.
   - The documentation of `StepEnded` says that the write of the state and the copy of what is sent are not in the time of
     the step: another component that waits for the lock has them in its time.
   - The exceptions to the order within one component name `LoadBegan` and `BeganAgain` too: they come from whichever task
     calls `settle`, so `LoadWentOn` can be heard before `LoadBegan`.
   - `PushRefused` says that nobody hears of a push through the side of `Runner::graph_side`.
   - `goes_on` (`world/on_the_line.rs`) can drop an answer of the watcher under the lock after a fault of the runner itself:
     drop it after the lock.
1. **The subscriber**, a new file `lib/src/observability/flow.rs`. It is the `Watcher` of the runner for one graph. When
   it is asked about a component it registers the series of that component and gives back the handles, one for each
   port. After that an order that moves costs adds only: no lookup, no lock, no allocation.

   | What it hears | What counts |
   |---|---|
   | `Processed`, no notice | 1 at the port. 3 with `steady`, when there was a step (B4: a record that the starting data had is no work) |
   | `Processed`, late | 9, also for a notice, as the number `late` of the status |
   | `Sent` | 2; 4 by kind, without an add of 0 |
   | `StepEnded` | 5 and 6 with `step`: `Done` is `success`, `Failed` is `error`, `Undone` is `cancelled`. With a time of the commit, 5 and 6 with `commit` too. A step of a logged graph has none: its store gets it later |
   | `LoadWentOn` | 3 with `bootstrap`; its commit as above |
   | `LoadEnded` | 5 and 6 with `load`; `GivenUp` is `cancelled` |
   | `PushRefused` | 8. `Transform` and `Schema` are both `does_not_fit`. No port is `port="none"` |
   | `BeganAgain`, `NoticeDue` | 10, 11 |
   | `Slow`, `PlaceLost` | 16, 17, with the id and the port of the sender |
   | `Pushed`, `Resized`, `LoadBegan`, a write of the log | nothing. `Taken` and `StepBegan` are not wanted |

   - Example: one order that is big. `orders`: 2 and 4 (`add`) go up by one. `big-orders`: 1, 2, 3, 4 and 5 by one, and
     6 gets one time. `email`: 1, 3 and 5 by one, and 6 gets one time.
   - A handle that counts for a record does not go through `ComponentObservations::update`: that takes a lock each time
     (read). So look at what happens after the end: `DataFlow::close` ends the runner, and nobody may hear of data after
     the telemetry of the graph has gone.
2. **The failures** (series 7) come from `Event::Failed` in `deliver`, and from nowhere else: a `run` that ends with an
   error has no moment. One failure is one add.

   | Failure | `error_kind` | `operation` |
   |---|---|---|
   | `Run` | `processing` | `run` |
   | `Step` | `processing` | `step` |
   | `StartingData` | `dependency` | `load` |
   | `Index` (the store could not be emptied for a new beginning) | `storage` | `load` |
   | `State` | `storage` | `run` for a source, `step` for the others |
   | `Panicked` | `processing` | the same |
   | `LostItsPlace` | `too_slow` | `step` |
   | `Runner` | `other` | `run` for a source, `step` for the others |

   The page does not have this table. It is the pick of this brief, for review. A hook that fails (`start`, `stop`) is
   counted where it is today (`observe` in `controller/launch.rs`), and no `Event::Failed` comes for it (inferred: the
   runner does not call the hooks). A failure that is counted twice is a fault.
3. **The engine gives it.** `DataFlow` has the subscriber when metrics are on, and `Running::new`, `options` and `over`
   take it. `follow_graph` tells it the role and the kind of each component before the runner gets the component
   (`ScopedComponent::described`, with the name of the implementation from `graph.snapshot.specifications`). The trial
   runner of a logged graph (`tries`) gets none: it does not carry data, and its components are registered a second time
   otherwise.
4. **Telemetry never stops a graph.** A series that the registry refuses (it is full, or the host has another definition
   of it) is missing. The log says it once for a graph, and the component works. `Operations::scope` fails a hook in
   that case: do not copy it.
   - What most components never have is registered when it first counts: 7 to 11, 16 and 17, and the `load`, `bootstrap`
     and `commit` parts of 3, 5 and 6. So `big-orders` has about 10 series of its data at the beginning, and not 30. The
     registry takes 16,384 for the whole host.
5. **Words.** The head of `flow.rs` says who is the owner of each boundary. The entry of `lib/AGENTS.md` on
   `observability` (line 57) says that it records nothing about the data and forbids these series. This step makes it
   untrue, so it changes here, and not only in the step `last`, where the plan has it.

You may change: `lib/src/observability.rs`, `lib/src/observability/flow.rs` (new), `controller/data_flow.rs` and
`controller/data_flow/logged.rs` (only what task 3 names), `lib/tests/observability/`, `lib/tests/support/metrics.rs`,
the one entry of `lib/AGENTS.md`. No other file of `controller/`, not the runner, no model and no rules page. No new
public name of `drasi-lib`.

## Tests

In `lib/tests/observability/data_flow.rs`, with one helper that gives a started graph, its scripts and the recorder.

| Test | Shows |
|---|---|
| `s7_the_counters_are_the_numbers_of_component_metrics` | after 100 orders, 1, 2 and 9 are `position`, `sent` and `late` |
| `b7_a_counter_goes_on_when_the_numbers_begin_again` | `sent` is 0 again, and 2 is not |
| `c6_a_step_counts_its_record_its_changes_and_its_time` | 1, 3, 5 and 6 of `email` for one order |
| `c6_a_query_counts_adds_updates_and_deletes` | 4, with the real query |
| `c6_a_failed_step_and_its_retry_are_two_calls_and_one_record` | 1 is 1, 5 is 2, 7 is 1 |
| `f3_a_refused_push_is_counted_with_its_reason` | 8, one case for each reason that a test can reach; say which ones it cannot |
| `c3_a_record_that_does_not_fit_the_schema_is_counted_at_its_port` | 8 at `orders` and in a step of `big-orders` |
| `f3_an_unknown_port_is_no_label` | 8 has `port="none"`, and no label has the word of the author |
| `c5_a_late_record_is_counted_once` | 9 |
| `b7_a_component_that_begins_again_is_counted` | 10 |
| `c10_a_notice_is_a_step_and_no_input` | 11 and 5 go up, 1 does not |
| `s4_a_slow_reader_is_counted_once_until_it_catches_up` | 16 of `audit` at `orders` |
| `s3_a_lost_place_is_counted_once` | 17 |
| `g9_a_place_lost_while_stopped_is_counted_once` | 17 is 1 after the start that fails for it, and 7 is 1 |
| `b2_a_load_counts_its_changes_as_bootstrap` | 3 with `bootstrap`, 5 with `load`, and 1 is 0 |
| `the_commit_of_a_query_has_its_time` | 6 with `commit`, the real query with its index store |
| `nothing_is_registered_when_telemetry_is_off` | the recorder is empty after 100 orders |
| `a_recorder_that_asks_the_graph_does_not_hang` | a recorder that calls `progress_metrics` in each add: nothing is called under the lock |
| `a_full_registry_stops_no_component` (new) | a context with room for few series: the orders reach `email`, and the log says it once |
| `a_component_with_another_kind_has_its_own_series` (new) | `email` gets another kind: new series have the new `component_kind`, and the old ones stand still |

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `while-you-work` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -E 'binary(observability)'` | all pass |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast`, once, at the end | all pass |
| `new-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -E 'binary(observability) and test(/^data_flow/)' --stress-count 20` | all pass |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

No other crate is built for itself. The speed: with telemetry off the runner gets no watcher, so nothing changes, and
the test `nothing_is_registered_when_telemetry_is_off` holds it. The price at basic is measured in the next step,
`speed`.
