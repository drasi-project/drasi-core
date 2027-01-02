# The replay of the unit model after the decisions 107, 109, 110 and 111

STEP replay-107-109: the replay makes new runs of the changed unit model on a real DrasiLib, each once with
drain-then-stop and once with stop, and its tables have only what still differs.

It comes after 8.2-put-back (`plan-8-2-put-back.md`, which has the decisions 110 and 111 in the code) and after part 3
of `decision-109-code.md`, and when the text of `model-decision-109.md` is in `lib/spec`. 107 is in the code
(99b7bad50). It has task 4 of that part 3 (the replay with `.stop_at_once()`), so part 3 does not do it.

You work in `<checkout>`, which the primary names, with the environment file that he names, as the only writer of code
there. Nothing is committed by you: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`, and
leave every change that is not yours. Begin every shell command with

```sh
source <files>/<environment file>
export PATH="$(dirname "$QUINT"):$PATH"
cd <checkout>
```

Run every cargo command and every loop of runs through `python3 lib/spec/overhaul/timed.py --label <label> --
<command>`, one cargo command at a time. You may use the simulator of Quint, and not the model checker. A fault beside
your tasks is one line in your report.

## Read first

- `lib/spec/AGENTS.md`, all of it, and `lib/spec/overhaul/plan.md`, sections 3.4, 3.7 and 5.
- `lib/tests/management/unit_replay.rs` and the files beside it, all of them, and the head of
  `lib/tests/management/unit_runs/make_runs.py`.
- `lib/spec/overhaul/reports/replay-2-report.md`: each difference that the replay found, with the action of the model.
- The lines 107 and 109 to 111 of `lib/spec/rules/decisions.md`; the words in `lib/spec/overhaul/call-sites.md`, 3.1;
  and in `lib/spec/drasilib_unit.qnt` the head ("How a change stops components"), the actions `requestStart`,
  `requestStop`, `requestRetry`, `putBack`, `beginApply`, `shutdown`, `partLeaves`, `partArrives` and `fails`, and the
  instance `drasilib_unit_requests`.

## What is there

The committed runs are from the model before decision 107, and no step since has changed the replay. `LEFT_OUT` and
`DIFFERS` (`unit_replay/left_out.rs`) say where a run is not compared any further, and each row of `DIFFERS` has an
ignored test. On 2026-12-31 the primary ran the ignored tests: these seven pass, because their faults are repaired:
`u1_a_start_tries_a_failed_creation_again_when_another_start_fails`, `u1_a_stop_of_the_instance_keeps_an_error`,
`u1_a_stop_of_the_instance_keeps_the_object_of_a_component_with_old_settings`,
`u1_nothing_starts_after_the_stop_of_an_empty_instance`, `u4_a_retry_after_a_failed_update_is_refused`,
`u4_a_start_after_a_failed_update_is_refused` and `u4_a_stop_of_a_failed_component_builds_its_settings_again`. More pass
since, by reading those of 8.2-put-back: run them all first, and take the list from that run.

The actions of the model are the same 27. What its new text changes here (read on 2027-01-01):

| Row | The model now | So the row |
|---|---|---|
| `AStartAfterAFailedCreation`, `ARequestThatIsAsItIsAlready` | refuses the first, and answers the second with Done | goes, task 2 |
| `AFailureOfAComponentWhoseRemovalFailed` | `fails` does not take such a component any more | goes: no run can have it |
| `APutBackAfterAFailedCreation` | builds it again when the apply had begun, and leaves it as it was before that (110) | goes, task 3 |
| `AShutdownWithARemovalThatHasNotEnded` | erases the data of a component that is being removed, also after a failed clean-up (111) | goes, task 3 |
| `APartThatLeavesAFailedRemoval` | keeps the component until a retry, and the part does not come back before (111) | goes, task 3 |

## Tasks

1. **New runs.** Write the files of `unit_runs/` again from the model as it is. Add the instance `requests` (`INSTANCES`
   in `make_runs.py` and in `unit_replay.rs`): it has the starts, the stops and the retries of one component in an
   instance that starts and stops, and a component that the definition does not start.
2. **The rows of decision 107 go.** `AStartAfterAFailedCreation` and `ARequestThatIsAsItIsAlready` leave `LEFT_OUT`: a
   start after a failed creation is refused on both sides, and a request for what is already so is `Done` on both sides,
   with no call on the component. Both ways are in the replay then, and a run shows each (`agrees`).
3. **The rows of `DIFFERS` that hold now go, each with its `#[ignore]`.** The test of such a row stays and says that
   DrasiLib does as the model (`agrees`, as `u1_a_retry_starts_nothing_in_an_instance_that_does_not_run`). Three of them
   are decided since:
   - `u5_a_put_back_builds_a_component_again_after_its_failed_creation` keeps its name, and a second test shows the
     other case, `u5_a_put_back_before_the_apply_leaves_a_failed_creation`.
   - `u1_a_shutdown_erases_nothing` becomes `u1_a_shutdown_erases_what_is_being_removed`.
   - `u4_a_removal_that_failed_ends_when_its_part_leaves` becomes `u4_a_removal_that_failed_stays_when_its_part_leaves`.

   Each old name gets its line in `lib/spec/overhaul/deleted-tests.tsv`. A run that was cut at such a row is compared
   further now, and can meet a new difference: see task 6.
4. **Each run a second time with `.stop_at_once()`** (decision 109). The head of the model says that both ways lead to
   the same answers and the same states at rest. So `Driver::apply` and `Driver::moves_the_part`
   (`unit_replay/driver.rs`) put the word on each request, and the five tests `…runs_of_…` make each run once without a
   word and once with it, with the same tables. A failure says which of the two it was. `requests` has no change, so it
   runs once.
5. **`make_runs.py`** stops looking at a run at two of these rows (the two `break`s in `situations`, with the comment
   "The two differences that most runs meet"): they go. Choose the seeds again, so that every row that is left, every
   situation and every action has a run. The list of `ACTIONS` and the texts of the tables stay true.
6. **One campaign.** Write the runs of one fresh seed to a folder outside the repository (`--out`, `--seed 0x300
   --samples 300 --all`) and replay them (`DRASI_UNIT_RUNS`). Each new difference is a finding. Judge it on the model
   and the rules: a fault of the driver is yours to repair; a fault of DrasiLib gets a row in `DIFFERS` with an ignored
   test and goes into the report, and you do not repair it; where the unit model and `unit_change.qnt` or
   `component_state.qnt` say different things, say so and give it a row in `LEFT_OUT` that names the owner.

You may change: `lib/tests/management/unit_replay.rs`, `lib/tests/management/unit_replay/`,
`lib/tests/management/unit_runs/`, and `lib/spec/overhaul/deleted-tests.tsv`. Nothing else.

## What is not in this step

- A repair of DrasiLib, and a change of a model.
- The instance `drasilib_unit_removal`: it has one component, and the driver is made for two. Its case, a part that
  leaves a failed removal, is in the runs of `wait`.
- Runs with a snapshot, with a store on disk or with an object of the program (`drasilib_unit_snapshots`,
  `drasilib_unit_store`): part 3 of the replay (`plan.md`, stage 6, step 14c), which has no brief.
- What a `stop` was told. The tests of decision 109 show that.

## Done means

fmt; clippy of `drasi-lib` and `drasi-test-graph` with `--all-targets -- -D warnings`; `python3 ci/check_code_names.py`;
all tests `unit_replay` of `-p drasi-lib -p drasi-test-graph -E 'test(/unit_replay/)'`, and with `--run-ignored all`
only those fail that still have their `#[ignore]`, each for the reason that it names; the campaign passes, apart from
rows of the tables; `python3 lib/spec/conformance.py` once, 0 known differences, 0 not allowed; each new or changed test
50 times with 16 at once (`repeat.py`). No long runs.

Stop and report when you meet a choice that the rules do not settle, a comparison that you would have to weaken, or a
warning of `timed.py`. Stop after 120 minutes of wall time and report where you are; task 6 is the one to leave.

## The report

```text
STEP replay-107-109: done | not done | blocked
The runs: <for each instance the seed, the runs that are kept, the steps compared of all steps>
Rows gone / rows left: <each by name>
The second way: <what differs with `.stop_at_once()`, or nothing>
The campaign: <seed, runs, steps compared, result>
New differences: <each: instance, run and step; what the model does, what DrasiLib does; the action; your judgement>
Oracle: <each command, and the runner's summary line>
Not done / Not confirmed: <…>
For the primary: <choices, each with the example and what you would pick>
```
