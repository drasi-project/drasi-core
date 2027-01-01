# Plan 8.2: what the random runs with the seeds 231 and 252 found

STEP 8.2-seeds: two checks of the kit say what the rules say, and an accepted setting that a component could
not take because it failed first comes with a new object at once.

You work in the one checkout, `<checkout>`, branch
`main-cg`. You are the only writer of code in it. Nothing is committed: never run `git commit`, `stash`,
`checkout`, `reset`, `clean` or `worktree`, and leave every change that is not yours. The primary may edit
files under `lib/spec/` meanwhile: leave them.

This machine has 10 processors, and the primary runs a model check beside you. Begin every shell command with

```sh
source <files>/overhaul-env.sh
cd <checkout>
export CARGO_BUILD_JOBS=6 NEXTEST_TEST_THREADS=6
```

It sets the build folder, Java, Python and the log of the times. Run every cargo command, and every loop of
runs, through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`, with the labels below. One
cargo command at a time. For reference on this machine: `drasi-lib` builds again after a change in 3 to 15
seconds, its 1,562 tests take 45 seconds, and one build of everything from nothing takes 100 seconds. A run
that takes more than twice that, or a warning of `timed.py`, is a fault to report and not to wait out.

## Read first

- `lib/spec/AGENTS.md`, all of it, and `lib/spec/overhaul/plan.md`, sections 2, 3.4 and 3.7.
- The rules P3, P8, P9, P12, P13, T3, G6, G9, UF4 and UF5 in `lib/spec/rules/computation-graph.md`, and the
  rules 17, 19 and 50 in `lib/spec/rules/drasilib-as-a-unit.md`.
- `lib/spec/unit_change.qnt`: `needsNew`, `onSameObject`, `stageDue`, `updateDue`, `switchReady`, `swapDue`,
  `switchedNode`, `busy`.
- `components/test-graph/tests/random_runs/` (`main.rs`, `run.rs`, `checks.rs`, `findings.rs`).
- In `lib/AGENTS.md` the lines on updates (they begin "Updates are separate from the lifecycle" and "The
  accepted lifecycle model").

The example: `orders` is a source, `big-orders` reads it, `email` reads `big-orders`. In the runs, `delivery`
and `delay` are models that read `pickup-state`, and `dashboard` is a reaction that reads several models.

## What was found, and how it was judged

The primary ran the seeds and read the code and the models. The judgements below are made; the place in the
code of point 3 is not shown yet.

### 1. The check for a slow reader (the kit is wrong)

Seed 231, `g7_s3_c2_random_runs_of_curbside_pickup`: 73 of 400 runs end with "S3, S5, G9: `dashboard` was too
slow, nobody started it: Some(Stopped)".

`dashboard` loses its place. The user stops it in the same moment, so it is Failed and is not to run. Then a
change gives it a new live setting, and it is Stopped at the next rest. The model does exactly this: an update
in place of a component that is Failed needs a new object (`needsNew`), the new object leaves it Stopped with
no failure (`switchedNode`), and nobody starts it, because it is not to run. The error of the flow is not
over: a new object that keeps the data keeps the error (UF5), so the next start of the user ends in Failed
first, and the start after it begins again (G9). In the failing runs the input of `dashboard` has no position,
which is right.

`a_slow_reader_stays_failed` (`checks.rs`) allows `Blocked` after a live setting and not `Stopped`.

### 2. Who retries for a name (the kit is wrong)

Seed 252, `g7_s3_c2_random_runs_of_high_risk_containers` and `c5_random_runs_with_a_window`: 60 of 60 runs each
end with "P8: a retry of the kept `high-risk-containers` calls nothing: … NotNeeded".

The `stop` of `dashboard` panicked while it was removed, so its removal is kept until a retry. Later changes
remove `high-risk-containers` and add it again. Those changes wait behind the name of `dashboard`, so the
configuration has another `high-risk-containers` than the graph. `frees_the_name` (`run.rs`) takes every such
component for a kept removal and retries it. The graph rightly refuses: nothing is wrong with
`high-risk-containers`. The comment above `frees_the_names` says what the user should do: what `fix` of the
cause says.

### 3. A setting that a failed component did not take (the graph is wrong)

Seed 231 again, 2 of 400 runs: "P4, G2: no line named it, and it is Some(Failed): [delivery#11 Build,
Initialize, Start, delivery#8 Dispose, delivery#11 Stop]".

A change gives `delivery` a new live setting. About a millisecond later `delivery` fails, because it was too
slow. No new object is built. The graph says Settled at three rests in a row, with `delivery` Failed and its
update still pending. Then the user changes `dashboard` only, and that change builds, starts and fails a new
object of `delivery`.

In the model the update of a Failed component needs a new object, the graph has that step to take
(`stageDue`, which is a part of `busy`), and it is taken by the change that brought the setting. So two things
are wrong: the new object comes only with a later change of something else, and the graph says Settled while
it has a step of its own (P12).

What the primary read, not shown by a run:

- `DrasiLib::settled` (`lib/src/lib_core/api.rs`, the part `let completing = …`) leaves out every pending
  update whose component has a failure.
- `update_component` (`lib/src/graph/engine/controller/reconcile/realize.rs`) can end in an error after the
  commit, for example `slot.take()?` while the `stop` of the failure goes on. `record_committed` (`execute.rs`)
  only notes such an error in the report. `execute_reserved` waits for the members of `plan.update` before the
  commit (`settle_members`), so what is left is the time between the commit and the turn of the component.
- The next pass finds the update pending and the component Failed, and builds a new object
  (`preview_with_updates` in `preview.rs`, `has_failed`). That is the build that comes too late.

## Tasks

1. **The check for a slow reader.** `Stopped` is right for a component that was too slow when, and only when,
   a live setting came since the last rest, the component is not to run (`to_run` is `Some(false)`), and one of
   its inputs still has no position. Then add a test without a seed to `findings.rs`,
   `uf5_a_new_object_of_a_stopped_reader_keeps_its_error`: `big-orders` loses its place; its `stop` is held; the
   user stops it; the `stop` is let go; it is Failed; a live setting comes; it is Stopped; a start ends in
   Failed, too slow; a second start runs and loads again. If the graph does not do one of these, that is a
   fault of the graph: stop there and report it.
2. **Who retries for a name.** The user of the runs does what the causes say: of the components that wait for
   their name, it retries those that `needs_fixing` names with `CleanUpFailed` and the fix `Retry`, once each,
   then waits for the rest and looks again, until none waits. A retry that calls nothing is still a finding
   (P8). When some wait and no such cause is there, that is a finding too (P13: a wait has a cause). Correct the
   comment of `frees_the_names`, and say nothing in it about the rest of the change: a later step changes
   that.
3. **The setting of a component that failed first.**
   - First make it happen without a seed, in a test that fails now. `too_slow_for_a_live_setting` and
     `g9_a_place_lost_during_a_live_change_is_told` in `findings.rs` are close to it. If you add lines to the
     code to see where it happens, take them out again.
   - Then: a component that is Failed, and whose object has not taken an accepted setting, gets a new object
     in the change that brought the setting (UF4, `needsNew`). It starts when it is to run, and when its place
     is lost it is Failed again for that (G9).
   - And: the graph is Changing while such an update is pending and the graph can go on with it by itself. It
     is Settled only when it cannot: a clean-up failed for good, the new object could not be built or waits for
     an absent part, or the object refused the setting. Look at both `settled` and `status().change`.
   - Look for the same gap in an update that needs a new object and in one of an open all-or-nothing change.
     Report what you find there. Repair it only when it is the same few lines.

You may change: the three files `checks.rs`, `run.rs` and `findings.rs` of the random runs; files under
`lib/src/graph/engine/controller/` and `lib/src/management/runtime/`; `lib/src/lib_core/api.rs`; tests under
`lib/tests/management/`; a line of `lib/AGENTS.md` that your change makes untrue; and
`lib/spec/overhaul/deleted-tests.tsv` when a test is renamed or goes. Nothing else. Never a model, a rules
page, `conformance.py`, `lifecycle_differences.tsv`, `choices.md`, `plan.md` or `status.md`.

No check of the kit gets weaker than tasks 1 and 2 say. No test is ignored, skipped or loosened. No setting,
no public name, no comment that says "for now", no `#[allow(dead_code)]`.

## Done means

Run each of these at the end, and give its summary line in the report.

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `lib-tests` | `cargo nextest run --locked -p drasi-lib --no-fail-fast` | all pass |
| `test-graph` | `cargo nextest run --locked -p drasi-test-graph --no-fail-fast` | all pass |
| `new-tests` | each new or changed test 20 times (`cargo nextest run … --stress-count 20`) | all pass |
| `random-stress` | `python3 lib/spec/overhaul/stress.py <out> 2000 4 231 g7_s3_c2_random_runs_of_curbside_pickup` | 0 failed |
| `random-stress` | the same with 60 runs, the seed 252 and `g7_s3_c2_random_runs_of_high_risk_containers`, then `c5_random_runs_with_a_window` | 0 failed |
| `random-range` | `DRASI_RANDOM_SEED=217 DRASI_RANDOM_SCRIPTS=40`, with `stress.py`'s last argument `40`, 20 runs, seed 217, curbside | 0 failed |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

`stress.py`
runs the test program that was built last, so build first (`cargo nextest run --locked -p drasi-test-graph
--test random_runs --no-run`). Its arguments: the folder for the output of failures, the runs, how many at
once, the seed, the test, the lines of a script (60), the scripts of a run (1). Put the output folder under
`<files>`.

The 2,000 runs matter: point 3 came in 2 of 400.

If a run with these seeds fails for another cause, do not repair it: report it with its shortest script.

## Stop and report, and do not decide, when you meet

- a choice that the rules do not settle;
- a rule that the code cannot follow as it is written, or a model that looks wrong;
- a test that you would have to weaken;
- a warning of `timed.py`: say what you found.

Stop and report where you are after 90 minutes of wall time.

## The report

```text
STEP 8.2-seeds: done | not done | blocked
The cause of point 3: <the place in the code, and how you showed it>
Changed: <files, lines added and removed>
Oracle: <each command, and the runner's summary line>
Tests: <new and changed, each with what it shows, and that it failed before>
Not done / Not confirmed: <…>
For the primary: <choices, each with the example and what you would pick>
Found and not fixed: <…>
```
