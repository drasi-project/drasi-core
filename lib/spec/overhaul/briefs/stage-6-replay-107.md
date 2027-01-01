# The replay of the unit model after the decisions 107, 110 and 111

STEP replay-107: the replay makes new runs of the changed unit model on a real DrasiLib, and its tables have only what
still differs.

It comes after the steps 107-code (`decision-107-code.md`) and 8.2-engine-4b (`plan-8-2-repairs-engine-4b.md`), and
after the text of `model-decision-109.md` is in `lib/spec`, because the decisions 110 and 111 change the unit model again.

You work in the one checkout, `<checkout>`, branch
`main-cg`. You are the only writer of code in it. Nothing is committed: never run `git commit`, `stash`,
`checkout`, `reset`, `clean` or `worktree`, and leave every change that is not yours, also the ones of the steps
before. The primary may edit files under `lib/spec/` meanwhile: leave them.

Begin every shell command with

```sh
source <files>/overhaul-env.sh
export PATH="$(dirname "$QUINT"):$PATH"
cd <checkout>
export CARGO_BUILD_JOBS=10 NEXTEST_TEST_THREADS=10
```

Run every cargo command and every loop of runs through
`python3 lib/spec/overhaul/timed.py --label <label> -- <command>`. One cargo command at a time. You may use the simulator
of Quint, and not the model checker.

## Read first

- `lib/spec/AGENTS.md`, all of it, and `lib/spec/overhaul/plan.md`, sections 3.4, 3.7 and 5.
- `lib/tests/management/unit_replay.rs` and the files beside it, all of them, and the head of
  `lib/tests/management/unit_runs/make_runs.py`.
- `lib/spec/overhaul/reports/replay-2-report.md`: each difference that the replay found, with the action of the model.
- The lines 107, 110 and 111 of `lib/spec/rules/decisions.md`, and in `lib/spec/drasilib_unit.qnt` the actions `requestStart`,
  `requestStop`, `requestRetry`, `putBack` and `beginApply`, and the instance `drasilib_unit_requests`.

## What is there

The committed runs are from the model before decision 107. `LEFT_OUT` and `DIFFERS` (`unit_replay/left_out.rs`) say where
a run is not compared any further, and each row of `DIFFERS` has an ignored test. On 2026-12-31 the primary ran the
ignored tests: these seven pass, because their faults are repaired:
`u1_a_start_tries_a_failed_creation_again_when_another_start_fails`, `u1_a_stop_of_the_instance_keeps_an_error`,
`u1_a_stop_of_the_instance_keeps_the_object_of_a_component_with_old_settings`,
`u1_nothing_starts_after_the_stop_of_an_empty_instance`, `u4_a_retry_after_a_failed_update_is_refused`,
`u4_a_start_after_a_failed_update_is_refused` and `u4_a_stop_of_a_failed_component_builds_its_settings_again`. More can
pass since: run them all first, and take the list from that run.

## Tasks

1. **New runs.** Write the files of `unit_runs/` again from the model as it is. Add the instance `requests`
   (`INSTANCES` in `make_runs.py` and in `unit_replay.rs`): it has the starts, the stops and the retries of one component
   in an instance that starts and stops, and a component that the definition does not start.
2. **The rows of decision 107 go.** `AStartAfterAFailedCreation` and `ARequestThatIsAsItIsAlready` leave `LEFT_OUT`: a start
   after a failed creation is refused on both sides, and a request for what is already so is `Done` on both sides, with no
   call on the component. Both ways are in the replay then, and a run shows each (`agrees`).
3. **The rows of `DIFFERS` that hold now go, each with its `#[ignore]`.** The test of such a row stays and says that
   DrasiLib does as the model (`agrees`, as `u1_a_retry_starts_nothing_in_an_instance_that_does_not_run`).
   Three of them are decided since (`decisions.md`, 110 and 111), each as the code does it: a put-back builds a component
   again that could not be built before the change when the change had built it, and leaves it alone when it had not
   (`u5_a_put_back_builds_a_component_again_after_its_failed_creation`; both cases get a run); a shutdown still erases the
   data of a component that is being removed (`u1_a_shutdown_erases_nothing`, which gets a name that says so); and a
   removal that failed stays when a part leaves (`u4_a_removal_that_failed_ends_when_its_part_leaves`, the same). Each new
   name gets its line in `lib/spec/overhaul/deleted-tests.tsv`.
   A run that was cut at such a row is compared further now, and can meet a new difference: see task 5.
4. **`make_runs.py`** stops looking at a run at two of these rows (the two `break`s in `situations`, with the comment "The
   two differences that most runs meet"): they go. Choose the seeds again, so that every row that is left, every situation
   and every action has a run. The list of `ACTIONS` and the texts of the tables stay true.
5. **A campaign.** Write all runs of two fresh seeds to a folder outside the repository (`--out`, `--seed 0x300` and
   `0x400`, `--all`) and replay them (`DRASI_UNIT_RUNS`). Each new difference is a finding. Judge it on the model and the
   rules: a fault of the driver is yours to repair; a fault of DrasiLib gets a row in `DIFFERS` with an ignored test and
   goes into the report, and you do not repair it; where the unit model and `unit_change.qnt` or `component_state.qnt` say
   different things, say so and give it a row in `LEFT_OUT` that names the owner.

You may change: `lib/tests/management/unit_replay.rs`, `lib/tests/management/unit_replay/`,
`lib/tests/management/unit_runs/`, and `lib/spec/overhaul/deleted-tests.tsv`. Nothing else.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-lib` | `cargo clippy --locked -p drasi-lib --all-targets -- -D warnings` | no warning |
| `unit-replay` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph -E 'test(/unit_replay/)' --no-fail-fast` | all pass |
| `unit-replay` | the same with `--run-ignored all` | only the tests that still have their `#[ignore]` fail, each for the reason that it names |
| `unit-campaign` | the tests `runs_of` on each of the two campaigns | pass, apart from rows of the tables |
| `new-tests` | the tests `unit_replay` 20 times (`--stress-count 20`), and once with 36 threads beside all tests of `drasi-lib` | all pass |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed |

Stop and report when you meet a choice that the rules do not settle, a comparison that you would have to weaken, or a
warning of `timed.py`. Stop after 120 minutes of wall time and report where you are.

## The report

```text
STEP replay-107: done | not done | blocked
The runs: <for each instance the seed, the runs that are kept, the steps compared of all steps>
Rows gone / rows left: <each by name>
The campaigns: <seeds, runs, steps compared, result>
New differences: <each: instance, run and step; what the model does, what DrasiLib does; the action; your judgement>
Oracle: <each command, and the runner's summary line>
Not done / Not confirmed: <…>
For the primary: <choices, each with the example and what you would pick>
```
