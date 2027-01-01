# Stage 8, step 6: what an operator sees of the data. What is common to all steps, and the step `catalogue`

STEP 8.6-catalogue (O2 of the plan): the names, units and labels of page 3.4 are in the contracts, and the older ones
are gone.

Accepted by the primary on 2026-12-31, with the picks of Part C. Written by reading only, at commit `b7ddaeaa0`
(2026-12-31). Nothing was built or run for it. "(read)" is what the code
says; "(inferred)" is what I concluded from it. "The page" is section 3.4 of `lib/spec/overhaul/call-sites.md`.

Part A is for every step of 8.6, and the other briefs call it "the common part". Part B is this step. Part C is for the
primary.

# Part A. The common part

## The steps

| | Brief `stage-8-step-6-…` | What is true after it | After | Stop after (minutes) |
|---|---|---|---|---|
| 1 | `moments` (new, before O4) | The watcher of the runner finds a component and a port without a name, and costs less | – | 120 |
| 2 | `catalogue` (O2) | The contracts have the 18 series and the spans of the page, and no older name | – | 90 |
| 3 | `author` (O5) | `Build::metrics()` | 2 | 75 |
| 4 | `counters` (O4) | Series 1 to 11, 16 and 17 count | 1, 2 | 120 |
| 5 | `speed` (O8) | The price of metrics is a number | 4 | 75 |
| 6 | `gauges` (O6) | Series 12 to 15 | 4 | 75 |
| 7 | `query` (O7) | Series 19 and 20 | 3, 4 | 75 |
| 8 | `end-to-end` (O9, first part) | Series 18 | 4, 5 | 75 |
| 9 | `trace` (O9, second part) | The runner carries a trace from record to record, for a watcher that wants it | 8 | 120 |
| 10 | `spans` (O9, third part) | The seven spans, and the price of one trace in 100 | 7, 9 | 120 |
| 11 | `last` (O10) | Measured again, every word true, nothing left that nobody calls | all | 60 |

In one working copy they come in this order, and each leaves all tests green.
- `moments` is first because it shows whether the way of the plan is cheap enough, and it touches no file of the other
  line of work.
- `catalogue` and `author` change the contracts, on which every crate is built. Bring both into the checkout together,
  so that the other line builds everything once and not twice.
- After `counters` an operator has what he asks for first: is data flowing, what was refused, who failed. That is the
  place to stop when the copy is needed for other work.

## How you work

You work in the checkout that you are given, `<checkout>`. You are the only writer of code in it. Nothing is committed
by you: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. The primary may edit files under
`lib/spec/` meanwhile: leave them. Begin every shell command with

```sh
source <files>/overhaul-env.sh
cd <checkout>
export CARGO_BUILD_JOBS=10 NEXTEST_TEST_THREADS=10
```

In another working copy read the file that the primary names in place of `overhaul-env.sh`: it names the build folder
of that copy. Run every cargo command and every loop of runs through
`python3 lib/spec/overhaul/timed.py --label <label> -- <command>`. One cargo command at a time.

**One selection of packages.** Each other selection builds one more variant of every crate, and that is what fills the
disk. All test runs of `drasi-lib` have `-p drasi-lib -p drasi-test-graph`, narrowed with `-E`. A brief names each other
crate that it has to build, and why. A bench is a release build, so it is one more variant too: build it twice in a
step, before and after, and not more often.

**The example**: `orders` -> `big-orders` -> `email`, and `audit` reads `orders` too. `C(email)` stands for the five
labels of a component.

**The tests of the series** are in a new file `lib/tests/observability/data_flow.rs` (one `mod` line in `main.rs`
there). They go through `DrasiLib` with the scripted components: `builder`, `started`, `settle`, `in_time` and `entered`
of `lib/tests/support/scripted_instance.rs`, and the recorder `RecordingMetrics` of `lib/tests/support/metrics.rs`
(`count`, `histogram`, `gauge_samples`, `wait_for`). `settings(metrics)` in `graph_observability.rs` shows how a graph
gets it.

**The speed.**
- *Off* is telemetry without metrics and without traces. The engine then gives the runner no watcher. All steps of 8.6
  together may make a hop and a chain of three hops at most **2 in 100** slower. The watcher of step O3 has used 0.8 to
  1.2 of these, in instructions. The rest is 0.8: 0.2 for `moments`, 0.3 for `end-to-end` and 0.3 for `trace`. When two
  runs of one program differ by more than such a limit, say by how much.
- *Basic* has no limit yet (Part C, question 3). The mark to beat is a watcher that only counts: a hop is 17 in 100
  slower with it, and a chain 33 (plan, O3).
- The wall time of this machine moves by more than that. So "off" is measured in instructions: `/usr/bin/time -l <bench
  program> --bench "hop, 1 thread" --scale 1`, and again with `--scale 3`. The difference, divided by the difference in
  records (the rounds are `--runs` and two more), is the price of one record without the start of the program. Keep the
  bench program of before in the build folder, as `speed-before/<step>`.

**When you stop.** Stop and report when you meet a choice that the page, choice 55 and the rules do not settle, or a
test that you would have to weaken, or when `timed.py` warns. Stop also at the minutes of the brief and say where you
are. The report: what changed, the summary lines, what each new test said before the change, the numbers, your own
decisions, the pieces that no test sees, and what you found and did not repair.

# Part B. The catalogue

It comes after nothing. It changes no path of a record, so it has no limit of speed. **90 minutes.**

## Read first

- `lib/spec/AGENTS.md`; the page; choice 55 in `choices.md`; sections 3 and 4 of `surveys/observation.md`.
- `METRICS`, `SPANS`, `MetricUnit` and `valid_category` in `components/contracts/src/telemetry/catalogue.rs`;
  `MetricRegistration::framework` in `registration.rs` beside it: a registration must have every label of the
  definition.
- `TelemetrySettings`, `ResolvedTelemetry` and `TelemetryProfile` in `components/contracts/src/telemetry.rs`.

## Tasks

1. **The 18 series of the page** in `METRICS` and `metric_names`, all at `Basic`, with the kind, the unit and the labels
   of the page. Six are there and change:
   - `drasi.component.inputs_processed` and `.outputs_emitted` get the unit `{record}` and the label `port`;
     `completion` goes.
   - `drasi.errors` gets `operation` beside `error_kind`.
   - `drasi.component.calls` and `.operation.duration` get the new values `step`, `load` and `commit` of `operation`.
   - `drasi.pipeline.end_to_end.duration` has no label of its own any more, and is at `Basic`.
   New units: `{record}`, `{push}`, `{restart}`, `{notice}`. New words in `valid_category`: `error_kind` has `too_slow`;
   `reason` has the eight of the page; `activity` has `processing`, `loading`, `waiting_for_sender`, `stopped` and
   `failed` (the page names only the first; these are the five of `Activity` in the contract).
2. **The spans of the page** in `SPANS`: `component.load` and `component.commit` are new; `source.publish`,
   `query.process`, `continuous_model.process`, `reaction.handle` and `query.evaluate` get the attributes of the page.
3. **What goes**, each with its constant, its units and its words. Nobody in the build gives one of these a value
   (read):
   - 16 series: `drasi.source.events_dispatched`, `drasi.query.{events_processed, results_emitted, engine.duration,
     commit.duration, outbox.entries, live_results}`, `drasi.reaction.{results_processed, dedup_skips, gaps_detected,
     recovery_triggers}`, and the five of `drasi.queue.*`.
   - 13 spans: `query.{commit, prepare_input, prepare_output, finalize, confirm_outputs, bootstrap}`,
     `{continuous_model, component}.confirm_outputs`, `pipe.{send, acknowledge}`, `reaction.handle_batch`,
     `component.scheduled`, `bootstrap.snapshot`.
   - The units `{delivery}`, `{enqueue}`, `{entry}`, `{envelope}`, `{gap}` and `{recovery}`. `catalogue.rs` alone names
     them.
   - `ObservationDetail::{Persistence, Deferred}` and `TelemetryProfile::Persistence`.
   - The settings `handled_branch` and `plugin_query_observations` of `TelemetrySettings`, with
     `with_handled_branch_latency`, `require_plugin_query_observations`, `handled_branch_limits`,
     `plugin_query_observations_required`, and the special case of the pipeline time in `allows_metric`.
   - These stay: `component.process`, `reaction.process` and `reaction.process_batch`, which
     `lib/src/observability/worker.rs` opens for a component's own work, the three spans of the lifecycle, and
     `control.apply`.
4. **The definition.** `TelemetryProfileName` (`components/contracts/src/definition/entries.rs`) loses `Persistence`.
   The text of the removed key `handledBranchLatency` in `definition/removed.rs` becomes "take it out: the profile turns
   it on". Write both schemas again with `DRASI_UPDATE_SCHEMAS=1`.
   - Example: a host has `telemetry: {profile: persistence}`. It is refused, and the text names `off`, `basic` and
     `debug`. A configuration that the store has with it is refused too: nothing is carried over (choice 55).
5. **The two places in `drasi-lib`.** `ComponentObservations::new` (`lib/src/observability/operations.rs`) registers
   `drasi.errors` with the error kind only: it must give `operation.label()` too. `bind` in `plugin_telemetry.rs` gives
   `plugin_query_observations_required: false`.
   - Example: `email` fails in `start`: `drasi.errors{C(email), operation="start", error_kind=…}` is 1.

## What goes, who holds it, and what waits for stage 9

The plan says that about 1,000 lines go and that the plugin SDK changes. By reading, about 300 lines go now and **the
SDK does not change**. The plugin boundary holds the rest:

| What stays | Lines | Who holds it |
|---|---|---|
| `telemetry/handled_branch.rs`, the types that carry a time: `HandledBranchToken`, `HandledBranchLease`, `-Transport`, `-Context`, `-Output`, `-Unavailable` | 175 | Two fields of `ExecutionContext` (`execution.rs`), four functions of `ExecutionScope`, `BatchTraceParent::select`. The SDK: `transport/timing.rs` (407 lines), `transport.rs`, `transport/telemetry.rs`, `export/call.rs`, `export/plugin.rs`, `lib.rs`, and one fixture of its tests. The table of the boundary: `TimingToken`, `HostTiming`, `BeginTiming`, `HANDLED_TIMING` in `components/plugin-abi/src/telemetry.rs` |
| The rest of that file: `HandledBranchTracker`, its key, limits and diagnostics | 563, and 404 of tests | Only tests make one: those of the contracts, those of `transport/timing.rs`, and the crate `lib/tests/handled-branch-ownership` (1,498 lines, 21 tests, its own workspace), which stays until the plugin boundary is decided (`briefs/old-path-26.md`) |
| `telemetry/query.rs` | 235 | `QueryObservationPhase` is in the signatures of the older SDK, which the plugins geometry, middleware, scheduler, view and the older half of query still use; with it `query_telemetry.rs` (422), `transport/query.rs` (281), and `QUERY_OBSERVATIONS` and `HostQueryTelemetry` of the boundary |
| `PluginTelemetryConfig::plugin_query_observations_required` | one field | It goes over the boundary. `false` is not written there (read) |

- A host outside this build loads the plugins that each push to `main-cg` publishes, and the boundary checks the size of
  each table (read; not tried). So no table changes before stage 9 brings the Host SDK back and both sides change at
  once.
- The Host SDK and its tests name the removed settings, the profile and the older series (`src/plugins/telemetry.rs`,
  `tests/query_observability.rs`, two documents of `tests/definition_corpus/`). It is out of the build, so no compiler
  says so: write the list into the report, for stage 9. `examples/lib/observability` names older series too: stage 12.

## Tests

| Test | Shows |
|---|---|
| `a_definition_with_the_older_profile_names_the_three_that_there_are` (`definition/tests.rs`) | task 4 |
| `a_failed_start_is_counted_with_its_operation` (`lib/tests/observability/graph_observability.rs`) | task 5 |

These change with what they test: the matrix of the profiles, the two that ask for query observations and the one that
uses two older names in `telemetry.rs`; `every_metric_has_a_valid_unit`; the tests of `registration.rs`; the document in
`definition/tests.rs`; the list of profiles in `lib/src/observability/operations/tests.rs`;
`observability/tests/metrics.rs`; and the names of older spans in `observability/tests/otel_context.rs` (only built with
the feature `otel-context`: change it by reading).
`opt_in_policy_obeys_profiles_signals_exclusions_and_validates_limits` in `handled_branch/tests.rs` tests a setting that
is gone: it goes, with a line in `deleted-tests.tsv`. The other 12 of that file stay.

You may change: `components/contracts/src/telemetry*` but `handled_branch.rs`, `execution.rs`, `execution_scope.rs` and
`query.rs` (the one test of `handled_branch/tests.rs` goes); `components/contracts/src/definition/`,
`components/contracts/schemas/`, `lib/src/observability/`, `lib/tests/observability/`, and `deleted-tests.tsv`. Not the
SDK, not the boundary, no model and no rules page.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-three` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph -p drasi-contracts --all-targets -- -D warnings` | no warning |
| `contracts-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -p drasi-contracts -E 'package(drasi-contracts)'`. The contracts are built for themselves here because their own tests change | all pass |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast` | all pass |
| `all-crates` | `cargo check --locked --workspace --all-targets`, once, at the end: about 50 crates use the contracts | no error |
| `new-tests` | the two new tests 20 times | 0 failed |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

# Part C. For the primary

## What is there of O1 to O10 (read, at `b7ddaeaa0`)

| | State |
|---|---|
| O1 | **Done**: the page, 20 series and 7 spans |
| O2 | **Not begun.** Only the two keys are refused in a definition (`REMOVED_KEYS`). The settings, the profile and every older name are in the contracts |
| O3 | **Done**, and it has grown: the watcher also hears of each write of a logged graph (`Moment::Stored`), and no series takes that. `drasi-lib` gives the runner no watcher (`Running::options`) |
| O4, O6, O9 | **Not begun** |
| O5 | **Not begun.** The kind is the fixed word `"component"`, in `controller/build.rs` and not in `controller/launch.rs`, as the plan and the survey say |
| O7 | **Not begun** |
| O8 | **Half**: `-- --watch` of `graph-runner/benches/speed`. There is no `lib/benches/speed`; the one bench of `drasi-lib` is `core_resource_soak` |
| O10 | **Not begun**: line 57 of `lib/AGENTS.md` still forbids these series. The step `counters` corrects it, because it makes it untrue |

## Files that the line of the engine changes too

Lines at `b7ddaeaa0`; none of these files had a change that is not committed when I looked (22:51).

| File | The lines of 8.6 | Step | The line of the engine |
|---|---|---|---|
| `controller/data_flow.rs` | 233 to 246 `struct Running`; 296 to 340 `new`, `options`, `over`; 388 to 401 `deliver` and its arm `Event::Failed`; 565 to 580 `struct DataFlow`; 591 to 605 `follow_graph`; 725 the call of `Running::new`; 1642 to 1660 `close`; 2384 and 2416 two unit tests | `counters`, `gauges` | 8.2-engine-3b: `Places::follow` (773 to 989), `returns` (1158), `has_again` (1195), `comes_back` (1500). 109-code reads `was_cut` (2292). The drafts of 16b: `Places::follow`, `calls` (348), `has_room` (358). No line is in both |
| `controller/data_flow/logged.rs` | 545 `tries`; 583 and 595 in `makes_the_logged_runner` | `counters` | 8.2-engine-3b expects no change. 16b: much, and later |
| `controller/build.rs` | 255, the word `"component"` in `Operations::scope` | `author` | 8.2-late and 109-code may change other functions of it; no brief names `scope` |
| `controller/launch.rs` | none: its three calls of `observe` (356, 557, 641) stay | – | 8.2-engine-4b and 109-code: what a `stop` is told, 630 to 650, around the call at 641 |
| `components/contracts/schemas/` | both files, without the profile | `catalogue` | 109-code writes `configuration-change.schema.json` again. Who comes second writes both again with `DRASI_UPDATE_SCHEMAS=1` |
| `graph-runner/src/` | `watch.rs`, `shared.rs`, `work.rs`, `side.rs`, `session.rs`, `runner.rs`, `world.rs`, `world/` | `moments`, `end-to-end`, `trace`; one call in `gauges` | no step of 8.2. The parts 2 to 5 of 16b change `world.rs`, `runner.rs` and `world/{on_the_line, without_a_plan, from_store}.rs`. So these steps come before 16b begins, or after its end |
| `lib/AGENTS.md`, `deleted-tests.tsv` | line 57; new lines at the end | `counters`, `last`; most | most steps |

## What only the owner can decide

Nothing waits for these: each has a pick, and the picks of choice 55 count (the questions 24 to 27).

1. **Question 23 of the page**: does the written form keep `instance.telemetry`? Pick: yes (A). An operator turns
   metrics on in the file, without the program.
2. **The rows of a result** (series 20). The query does not know how many rows it has: no state can say how many entries
   it holds. Pick: the query keeps the number in its state, one small entry more in a step that changes a row. The other
   choice: no series 20.
3. **How much may telemetry at the basic profile cost?** Only "off" has a limit. Pick: no limit until step `speed` has
   the numbers. If a hop is more than 20 in 100 slower, he decides what leaves the basic profile.
4. **How far is the disk behind?** `disk` is 200 writes behind, and `orders` waits for it. No series says so, and the
   runner already tells it. Pick: two series of the graph, how many writes wait and how long a write takes, in a later
   step, because the page does not have them.
5. **A large graph.** The registry takes 16,384 series. A component has about 45 (judged), so about 360 fill it. Pick: a
   series that most components never have (a refused push, a failure, a lost place) is registered when it first counts.
   What does not fit is missing, and the log says so once.
6. **A series cannot end.** `audit` leaves, and the page says that `drasi_reader_behind{C(audit)}` ends. The library for
   metrics has no call for that. Pick: a gauge goes to 0 and a counter stands still, as `drasi.component.info` does
   today. The sentence of the page changes.
