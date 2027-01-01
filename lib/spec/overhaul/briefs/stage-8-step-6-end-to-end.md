# Stage 8, step 6, `end-to-end`: the time from a source to the end of a reaction

STEP 8.6-end-to-end (the first part of O9 of the plan): each reaction that ends a step says how long ago the graph
accepted the push that caused it (series 18 of the page).

First read Part A of `stage-8-step-6-catalogue.md` ("the common part"). This step comes after `counters` and `speed`,
and before the traces, which go the same way through the runner. **75 minutes.**

## Read first

- "The time from a source to the end of a reaction" on the page, and its picks in choice 55.
- `Stored` and the function `outputs` in `graph-runner/src/world.rs`; `record_to_bytes` and `record_from_bytes` in
  `graph-runner/src/stored_form/values.rs`; `GraphSide::push` in `side.rs`; `StepWatch` in `work.rs`.

## What is there (read)

- `Stored` is the record as the runner keeps it: its id, its changes and its place in the log of the outside system.
  `outputs` makes it for a push and for a step; for a step it has the id of the record that caused it. The stored form
  makes it from the bytes of the log.
- A record has a Graph Time, and that is no help: it is in milliseconds, it stands still with a paused clock, and a
  record that a step sends has the time of the step. So the runner keeps the moment of the push beside it.

## Tasks

1. **The record keeps the moment of its push**: `accepted: Option<Instant>` in `Stored`, the `Instant` of tokio.
   - A push of `orders` sets it, when the watcher of `orders` wants the time. The clock is read once for a push, before
     the lock is taken, so a wait for the lock is in the time.
   - A record that a step sends has the one of the record that caused the step. At a join that is the record of the step
     and not the older one that waits there (C6).
   - None: a notice, starting data, what a notice or a load sends, and a record that comes from the log of an earlier
     process. The log does not get it: `record_to_bytes` leaves it out, and no stored form changes.
   - Example: `orders` pushes order 7 at 10:00:05. `big-orders` sends its result at 10:00:07 with 10:00:05 in it.
     `email` ends at 10:00:48: 43 seconds.
2. **The end of a step says it**: `Moment::StepEnded` has the time since then, when the outcome is `Done` and the record
   has a moment. The step reads the clock at its end already: no other read.
3. **The subscriber** (`lib/src/observability/flow.rs`) gives it to series 18 for a reaction, and for nothing else. It
   wants the time only when that series is on (`excludeMetrics` can take it out).
   - In a logged graph "accepted" is when the graph took the push, and not when the store had it: the record moves from
     then on. This is the pick of this brief, for review.
4. **Measure** as `speed` does: off, and basic with and without series 18.

You may change: `graph-runner/src/{watch, world, side, work}.rs`, `graph-runner/src/stored_form/values.rs` and its
tests, `graph-runner/tests/runner/watch.rs`, `lib/src/observability/flow.rs`, `lib/tests/observability/data_flow.rs`.
Not `graph-flow/`, not `controller/`, no model and no rules page.

## Tests

| Test | Where | Shows |
|---|---|---|
| `the_time_from_orders_to_email_has_one_sample_for_a_record` | `lib/tests/observability/data_flow.rs`, paused clock | one big order: one time for `email` and one for `audit`. A small order: one for `audit` only. Starting data and a notice: none |
| `the_time_to_email_includes_the_wait_for_a_retry` | the same | `email` fails once and is started 40 seconds later: one time, and it is 40 seconds or more |
| `c6_a_join_has_the_time_of_the_record_that_caused_the_step` | `graph-runner/tests/runner/watch.rs` | two sources, the later push ends the step: its time and not the other |
| `l4_a_record_from_the_log_has_no_time` | `graph-runner/tests/runner/` beside the other tests of a logged graph | a crash between the push and the step: the step ends, and it says no time |
| `who_does_not_want_the_time_gets_none` | the same as the third | the watcher of `orders` does not want it: the end of a step says no time |

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-three` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph -p drasi-graph-runner --all-targets -- -D warnings` | no warning |
| `runner-tests` | `cargo nextest run --locked -p drasi-graph-runner --no-fail-fast`. The crate is built for itself: the record and its stored form are there | all pass |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast`, once, at the end | all pass |
| `speed-off` | the bench of the runner, a hop and a chain, in instructions for a record | at most 0.3 in 100 more than before this step |
| `speed-basic` | `flow_speed`, with and without series 18, in turns, five times each | the number. Above 2 in 100 question 25 of the page goes back to the owner with it (choice 55) |
| `new-tests` | the five, 20 times | 0 failed |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |
