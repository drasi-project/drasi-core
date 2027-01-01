# Stage 8, step 6, `last`: measured again, and nothing left over

STEP 8.6-last (O10 of the plan): the price of all of step 8.6 is known, the words of the repository are true, and what
nobody calls is gone.

First read Part A of `stage-8-step-6-catalogue.md` ("the common part"). This step comes after all others. **60
minutes.**

## Tasks

1. **The price of all steps together.** The bench of the runner of now against the program of before the step `moments`,
   without a watcher, in instructions for a record, for the hop and the chain. With the 0.8 to 1.2 in 100 of step O3 the
   sum is at most **2 in 100**. Then `flow_speed`: off, metrics, metrics with one trace in 100, in turns, five times
   each.
   - The answer for the owner is one sentence for each, with the numbers of `orders` -> `big-orders` -> `email` and the
     real query, for example: "where 45,000 orders a second went through, 4x,000 do with metrics".
   - Above the limit: find the step that brought it (the programs of before and after each step are in the build
     folder), and report. Do not repair by taking a test or a series out.
2. **The words.**
   - `lib/AGENTS.md`, the sentence on `observability` that step `counters` changed: it names all owners now (the
     subscriber `flow`, its spans, and the gauges), and says what is still not there: no series of a queue, no
     observation of a transaction of a query.
   - `graph-runner/src/lib.rs`, where it names `Options::watcher`, and the head of `watch.rs`.
   - The heads of the files of `lib/src/observability/` and of `lib/tests/observability/`. `metrics_e2e.rs` there says
     that it holds the metrics of the normal work and has one test, about a component that does not exist (read): move
     the test and take the file out.
   - The documents for people (`docs/reference/telemetry.md`, the walkthrough and the board of
     `examples/lib/observability`) wait, as all of them do. Write into the report what is untrue in them now.
3. **What nobody calls.** Look at each of these, and take out what has no caller but its own test. Each test that goes
   has its line in `deleted-tests.tsv`.
   - In the contracts: units, categories and functions of `telemetry/` that only the older series had. Not the types of
     the boundary (the table in `catalogue`).
   - In the runner: moments and fields of moments that no watcher reads, also not a test that shows a rule.
   - In `drasi-lib`: what the subscriber made needless in `operations.rs`.
   - **Not** `worker.rs` with `reaction.process`, `reaction.process_batch` and `component.process`. By reading only
     tests open these now. They are public, and a component of the outside may use them for its own work. Whether they
     stay is decided when the plugins move.
4. **The page and the plan.** You do not change them. Write into the report the sentences that the primary changes: what
   a series does when its component leaves, the table of `operation` and `error_kind` for a failure, the five values of
   `activity`, where the number of rows comes from, and the measured costs in place of the judged ones.

You may change: `lib/AGENTS.md`, `lib/src/observability/`, `lib/tests/observability/`,
`components/contracts/src/telemetry/` but the types of the boundary, `graph-runner/src/watch.rs` and the docs of
`graph-runner/src/lib.rs`, and `deleted-tests.tsv`. No path of a record changes in this step.

## Tests

No new one. All 30 tests of section 6 of the survey are there by name, or the report says where the one went: compare
the list with `cargo nextest list`.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast` | all pass |
| `contracts-and-runner` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -p drasi-contracts -E 'package(drasi-contracts)'`, and `cargo nextest run --locked -p drasi-graph-runner`: only when task 3 changed them | all pass |
| `all-crates` | `cargo check --locked --workspace --all-targets`, once, at the end | no error |
| `speed-off` | task 1 | at most 2 in 100 with step O3 |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |
