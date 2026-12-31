# Plan 8.2, repairs in the engine, step 2: failures that stay, and who runs

YOUR TREE IS A COPY: `<work>/.overhaul/trees/wd/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=4 NEXTEST_TEST_THREADS=4` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. Your share is 4 processors, also for
repeated runs: never run more than 4 test programs at once.
Your name for messages and labels is `e2`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer puts the store of a logged graph under DrasiLib. Its files under
  `lib/src/graph/engine/controller/` are `data_flow.rs`, `deploy.rs`, `reconcile/commit.rs` and
  `reconcile/realize.rs`. The brief names the two places of `reconcile/commit.rs` that are yours.
- One engineer works in `lib/src/management/request.rs` and `lib/src/management/runtime/` (an object of the
  program in an all-or-nothing change). There you change only the doc of `begin_again`, what task 4 forces
  in `runtime/driver.rs`, and what task 8 forces in `runtime/update_planning.rs` and `runtime/handle.rs`.
  Keep each change small and name it in the report.
- One engineer writes tests only, in a new file under `lib/tests/management/`. You each add one `mod` line
  to `lib/tests/management/main.rs`: add only yours.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

`ctl/` is `lib/src/graph/engine/controller/`, `rec/` is `ctl/reconcile/`, `rt.rs` is `graph/runtime.rs`. Other
paths without `lib/` begin at `lib/src/`.
"The page" is `.overhaul/reports/d82-causes.md`; its patches are `.overhaul/scratch/d82/patches/A` to `O`.
A model action without a file name is in `lib/spec/component_state.qnt`. A number in brackets is a finding.
## What this step is
Example: `orders` -> `big-orders` -> `email`; `big-orders` keeps its data in the store `disk`.
**Today** `stop` of `orders` fails, the user removes `orders` and asks for a retry: the graph forgets the
removal, and `settled` says that the change could not be applied (3). The first step made "to run" one fact.
Eleven findings of the random runs are left: 2, 3, 4, 5, 10, 15, 16, 18, 20, 21, 22.
**The design**: rules P5, P8, P9, P12, P13, T3, G7, G9, K2 of `lib/spec/rules/computation-graph.md`, U1 of
`lib/spec/rules/drasilib-as-a-unit.md`, and:
- `requestCleanupAgain` calls the failed hook again; it keeps the failure, `toRun` and `retire`.
  `stopReturnsOf` gives Failed when a failure is on record. `settle` leaves a Failed component Failed.
- `requestRemove` is valid in every state, and calls no hook when a clean-up is `stalled`: it failed and the
  retries are used up. While a retry runs, `stalled` is false (`inProgress`).
- `graphWillAct`, `inProgress`: the graph is Changing while it will act by itself (P12).
- `unit_change.qnt`: `updateDue`, `needsNew` look at the state when the update is made. `failsTheChange`: a
  changed component whose clean-up is `stalled` fails its change.
- `drasilib_unit.qnt`: `wantsRun` is "the instance runs, and the component is to run". `requestStart` only
  sets `toRun`. `start` sets `toRun` of every component from `AUTO_START`; `stop` leaves it.
**This step makes** failures that stay until their own way out, and a component that runs only while the
instance runs. Its findings: 3, 4, 5, 10. **The next step**, by another engineer after you: changes that
wait for an operation, and a reader that keeps its object (2, 15, 16, 18, 20, 21, 22). Leave those.
## What is there
- 3, 4: `Runtime::retry_component` (`rt.rs`) calls `ComponentHandle::end_failure` when a `stop` failed: a stop
  request with `Asked::Retry`. It keeps "to run", but `begin_stop_reply` (`ctl/stop.rs`) still removes
  `failed_before_stop` and `stop_again`, so the first failure and the removal are forgotten.
- 5: `stop_instance` (`rec/waits.rs`) calls `acknowledge_stop` for each Failed component that it meets.
- 10: `publish_next_steps` (`ctl/operations.rs`) counts queued starts, switches and `starting`, not the start
  that follows a retry. `Runtime::start_again` ends the failure, then sends the start.
- Task 4: `Driver::realize` (`management/runtime/driver.rs`) makes an error ("component transition did not
  commit") of each report that did not commit. `status.error` is read by `settled` and `status_of`
  (`lib_core/api.rs`), `retry_creation`, `retry_component` (`rt.rs`), `management/runtime/handle.rs`,
  `management/runtime/open_change.rs` and the driver itself.
- `stop_again` (`rec/waits.rs`) looks only at the components of the new definition, so not at a kept removal.
  It raises `retries` BEFORE the hook runs. So `own_retry_due` (`graph/component/lifecycle.rs`) is false while
  the last allowed `stop` runs, and three places take the clean-up as failed for good too early:
  `tells_failures` (`ctl/open_change.rs`), `stalled` and with it `in_progress` (`lib_core/api/state.rs`).
- `Runs::alone` (`ctl/to_run.rs`): a person's start in a stopped instance runs that one component. Used in
  `to_run.rs`, `handle_requests.rs` (`Start`, `StartMembers`, `Stop`), `event_loop.rs` (`Command::Start`) and
  `rec/commit.rs` (the loop of the removals). A bare graph, not of an instance, always runs (`Runs::default`).
  `decide_start_members` (`ctl/start.rs`) reads `to_run`, not whether the instance runs.
- `DrasiLib::start_component` answers `Started::Running` or `Started::Waiting(causes)` (`status.rs`). No
  variant of `Started` or `Problem` says that the instance does not run.
- `autoStart` of a component that stays sets "to run" at once in two places: `commit_desired`
  (`rec/commit.rs`, the loop with `before`) and `Command::Policy`, which is in `ctl/event_loop.rs`. The head
  of `to_run.rs` names a new `autoStart` as a writer.
- `begin_again` (`management/request.rs`): its doc says "It starts nothing".
- The kit (`components/test-graph/tests/random_runs/`): `without_the_findings` (2), `is_left_out` (3, 5, 15),
  `ends_with` (4, 5, 18, 20, 21), `is_lost_in_an_exchange` (22), `is_given_up` (2), `never_goes_on` (20),
  `the_retries_end` (10); in `run.rs`, `finding("finding 2", ..)`; in `checks.rs`, the skip `is_back` (16).
**The patches on this tree** (a dry run of each alone, on a copy; nothing was applied or built). They are
trial repairs on an older tree: read them as hints for your findings, and apply none as it is.
- Fit: D (`rec/execute.rs`, `rec/waits.rs`), I (`rec/waits.rs`), N (its place is now `has_begun_or_is_ready`).
- F fails: `Places::follow` is different. H fails: `retry_component` now uses `end_failure`.
- K: 2 of 3 parts fail, in `rec/preview.rs`. L: only the part in `event_loop.rs` fits; it needs D and the lost
  `stopped_by_request`. M: the part in `waits.rs` fits, that in `execute.rs` does not. The others are done.
**The four files of the other engineer** (the store of a logged graph). This step changes:
- `rec/commit.rs`: the loop with `before` in `commit_desired`, and the line `runs.alone.remove`. Change
  these two places and nothing else there, and name them in the report.
- `ctl/data_flow.rs`, `ctl/deploy.rs`, `rec/realize.rs`: change nothing. If a task cannot be done without
  it, tell `main` first.
## Tasks
Each task takes `#[ignore]` off its tests in `findings.rs` and their cases out of the kit.
1. **A failure stays until its own way out (3, 4, 5, 10).**
   - A retry of a failed `stop` or `dispose` calls the hook again and changes nothing else. The removal of
     `orders` goes on (3), and the first failure is told after it (4).
   - When the sender of a Failed component leaves or comes back, the component stays Failed (5).
   - `settled` never answers between a failure and its new start, also in `Runtime::start_again` (10).
2. **The last retry is waited for.** While the graph calls the last allowed `stop`, the component is not
   stalled: an open change is not put back, the graph is Changing, and `CleanUpFailed` is not told. When that
   call fails, the failure is told in all three places.
3. **A component runs only while the instance runs.** A start of `email` in a stopped instance is accepted:
   `email` is to run, no hook is called, and the answer is `Started::InstanceNotRunning` (a new variant,
   see "Decided for you"). `Runs::alone` is gone. The start of the instance sets "to run" from the definition.
   A retry in a
   stopped instance starts nothing. A bare graph in a test runs as before.
4. **A clean-up that failed is no error of the change (3).** A report whose only failures are of a `stop` or a
   `dispose` does not reach `status.error`. With retries left the graph is Changing; without them it is
   Settled and names `CleanUpFailed`. Any other failure stays an error. Check each reader of `status.error`.
5. **A removal whose clean-up failed for good is kept.** It calls no hook by itself, and it does not hold the
   rest of its change. A retry request for the component ends it, also when the definition no longer has it.
6. **A new `autoStart` changes nothing at once.** It is read at an addition and at a start of the instance. No
   Running component is left that is not to run (`activeHasItsInputs`).
7. **The words follow.** The doc of `begin_again` says that after a creation that failed for good the graph
   builds and starts the object. `lib/AGENTS.md` and the heads of `to_run.rs` and `findings.rs` are true.
8. **A start of a group sets "to run" only where the model does.** `StartMembers` (`ctl/handle_requests.rs`)
   writes "to run" for its members. Three callers use it: the start of the instance (`rt.rs`), the start
   after a restart of the instance (`management/runtime/handle.rs`), and the driver, which starts a
   component again after its own stop for a change (`management/runtime/update_planning.rs`). In the model
   only a start request of a person and the start of the instance write it (`requestStart`, `start`). So the
   driver starts a component only when it is to run, and `StartMembers` writes nothing that
   `Command::InstanceStarts` has not written. A component that the user stopped stays Stopped through a
   change that gives it a new part.
## Decided for you
Numbers: choices.md, "The repairs in the engine (plan 8.2)":
- (2) "A start of the instance sets "to run" from the definition (`autoStart`) for each component, also for
  one that a request stopped before, and a stop of the instance leaves it".
- (6) A retry of a failed component that the user had stopped "leaves it Stopped". (9) After `begin_again` for
  a creation that failed for good, "the graph builds and starts the object".
- (8) "A kept removal does not hold the rest of its change, which is best effort; a retry request for the
  component ends it, also when the new definition no longer has the component."
- The entry "A removal does not call a clean-up again that failed for good": "the graph calls `stop` again
  only at a retry request, a stop request or a shutdown", and the list of what needs fixing names it.
- The entry "A retry during the apply [...]": "only a component whose retries are used up fails the change."
- Choice 37: a reader whose sender comes back starts again as the same object.
- plan.md 8.2 (c): "a report whose only failure is a `stop` or a `dispose` is no error of the change".
- By main, on what the draft left open (in `choices.md` of the main tree, not in your copy):
  - The answer of a start in an instance that does not run is a new variant, `Started::InstanceNotRunning`.
    Its doc: the instance does not run, so the component does not; the next start of the instance starts each
    component whose definition says `autoStart`, and only those. It is no `Cause`: nothing needs fixing, and
    the list of what needs fixing stays empty in a stopped instance. A program reads it so:
    `match core.start_component("email").await? { Started::Running => .., Started::Waiting(causes) => ..,
    Started::InstanceNotRunning => .. }`.
  - A change whose removal is kept counts as applied: `settled` answers when the graph has no step of its
    own left (P12), and the kept removal is in what needs fixing as `CleanUpFailed` with its fix (P13). No
    second mark.
  - A new `autoStart` of a component that stays changes nothing at once (the older pick 5 is withdrawn).
  - The findings that have no exact model action follow the rules in words. A step of the model is whole,
    so what the code does in between must end where a sequence of model steps ends.
  - Where a report of an engineer and the code differ, the code is right.

## Not in this step
- Findings 2, 15, 16, 18, 20, 21, 22 and the third sighting; the skip `is_back` in `checks.rs`; the check
  for `External` in `open`; one time limit for a shutdown. They are the next step: their tests stay ignored.
- A change of a model, a property or a rule. `graph-runner/`. Absent resources, the logged graph.
- The failure of the test of 20 that nobody explained, 1 in 60 runs (plan.md 8.2 (c2)): keep the output.
## Tests
In `findings.rs`, each exists and is ignored today:
- `t3_a_removal_goes_on_after_a_stop_that_failed` (3): a retry keeps the removal (`requestCleanupAgain`).
- `p13_a_failure_is_still_told_after_a_stop_that_failed` (4): the first failure is told (`stopReturnsOf`).
- `p13_a_failure_is_still_told_after_the_sender_left_and_came_back` (5): Failed stays Failed (`settle`).
- `p12_a_graph_that_tries_a_component_again_is_not_settled` (10): Changing till the start (`graphWillAct`).
New, in `lib/tests/management/` (a file of your own, with one `mod` line in `main.rs`):
- `t3_a_removal_calls_no_clean_up_that_failed_for_good`: no hook, no error of `settled`, `CleanUpFailed` is
  named, a retry ends the removal (`requestRemove`, `requestCleanupAgain`).
- `p12_a_removal_whose_stop_can_pass_is_changing`: `settled` gives no error, and `orders` goes (P12).
- `p9_a_start_after_a_failure_has_no_rest_between`: `settled` waits for the start (`requestStartAgain`).
- `u1_a_start_of_a_component_waits_for_the_instance`: the answer is `InstanceNotRunning`, no hook is called
  before the start of the instance, and nothing needs fixing (`wantsRun`).
- `p9_a_change_does_not_start_what_the_user_stopped`: `big-orders` is stopped by a request and then gets a
  new part by a change; it stays Stopped (task 8).
- `u1_a_new_auto_start_counts_at_the_next_start_of_the_instance`: nothing starts or stops at the change; the
  next start reads it (`aStartStartsWhatIsToRun`, `activeHasItsInputs`).
- `u5_the_last_retry_of_a_stop_is_waited_for`: `retryLimit` 2, two failures of `stop` that can pass; the third
  `stop` passes and the change is applied (`failsTheChange`).
**Tests that must change.** By reading, 22 tests start one component in an instance that was never started and
expect it to run or to fail there; each must start the instance first. All are in `lib/src`: 14 in
`graph/runtime/tests.rs`, 3 in `graph/runtime/tests/lifecycle.rs`, 5 in `lib_core/tests/lifecycle_events.rs`.
I found none in `lib/tests/` or `components/test-graph`.
- `failed_retirement_retains_the_actual_owner_for_deprovisioning` (one of the 14) also expects that `settled`
  is an error and that a removal calls the failed `stop` again: against tasks 4 and 5. Its assertions change.
- `p9_a_retry_does_not_start_what_the_user_stopped` (`lib/tests/management/to_run.rs`) uses a new `autoStart`
  to make `email` not to run at once: against task 6. It needs another way.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label e2-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/e2/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Delete what loses its last user; add no `allow`.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --all-targets -- -D warnings` (and once for `-p drasi-lib` with `--features otel-context`), `cargo fmt -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The tests of the findings that lost `#[ignore]`, and your new tests, 20 times in a row (`--stress-count 20`,
  with a filter that names them). The random runs once: `cargo nextest run --locked -p drasi-test-graph
  --test random_runs --no-fail-fast`. A new failure that a seed shows is a finding: make its smallest test
  in `findings.rs` with `ignore`, leave its case out, and name it in the report.

## Report (final message, at most 30 lines)

First: the call site of a start in an instance that does not run, and what the program reads. Then what you built for each of the eight tasks, in one line each. Each finding whose test passes now, and each that does not. How many of the 22 tests changed, and each test whose assertions changed for another reason, with the reason. Each place you changed in the files of another engineer. What the next step (findings 2, 15, 16, 18, 20, 21, 22) must know. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 200 minutes.
