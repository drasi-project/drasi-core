# Plan 8.2, repairs in the engine, step 4, part a: the instance beside a failed component

YOUR TREE IS A COPY: `<work>/.overhaul/trees/wp/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=4 NEXTEST_TEST_THREADS=4` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. Your share is 4 processors, also for
repeated runs: never run more than 4 test programs at once.
Your name for messages and labels is `e4a`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- A finished step that is not in your tree changed `lib/src/management/pruning.rs` with its tests,
  `rt/driver.rs`, `rt/handle.rs`, `rt/open_change/steps.rs` and `lib/tests/management/keeping_ends.rs`
  (`rt/` is `lib/src/management/runtime/`). Change nothing there: task 4 only moves the CALL of
  `start_pruning` in `lib/src/lib_core.rs`.
- One engineer repairs `Runtime::retry_component` (`lib/src/graph/runtime.rs`) now: its wait has no end
  in some orders of the tasks, so `t3_a_removal_after_a_stop_that_panicked_in_a_switch`
  (`lib/tests/management/until_its_way_out.rs`) fails about 7 times in 100 with "the retry did not end".
  That failure is known and NOT yours. Change neither that function nor that test, and name every other
  test that fails even once.
- One engineer works in `lib/src/lib_core/api.rs`, `rt/prepare.rs`, `lib/tests/management/drasilib_unit.rs`
  and `until_its_way_out.rs`, and changes one other test function of `lib/src/graph/runtime/tests.rs`.
- One engineer writes `lib/tests/management/unit_replay*` and `unit_runs/`. Change nothing there: `main`
  takes each `#[ignore]` and each row of the replay away after your step.
- A finished step that is not in your tree changed `ctl/data_flow.rs`, `ctl/data_flow/logged.rs`,
  `ctl/deploy.rs`, `lib/src/graph/component_stores.rs` and `ctl/tests/logged.rs`. Change nothing there.
- Your files: `lib/src/graph/runtime.rs`, `lib/src/lib_core.rs`, `ctl/drain.rs`, `ctl/stop.rs`,
  `ctl/states.rs`, `ctl/handle_requests.rs`, `ctl/event_loop.rs`, `ctl/switch.rs`, `ctl/to_run.rs`,
  `lib/src/graph/component/lifecycle.rs`, the new `ctl/tests/instance_stop.rs`, the test files that the
  section "Tests" names, the one test function of task 9, `lib/spec/overhaul/deleted-tests.tsv`, and the
  sentences of `lib/AGENTS.md` that the tasks name. If a task cannot be done without another file, tell
  `main` first.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.


Short: `ctl/` = `lib/src/graph/engine/controller/`, `rt.rs` = `lib/src/graph/runtime.rs`, "the unit model" =
`lib/spec/drasilib_unit.qnt`, "the replay" = `lib/tests/management/unit_replay.rs`.

## What this step is
Example: an instance with the source `orders` and the reaction `email` (component 0 and 1 of the unit model).

**Today.** `email` is Failed, or runs with its old object because its new one could not be built. The host
stops the instance: the error of `email` is gone (D1), or its old object is disposed and the new one is built
(D2). The host starts the instance and `orders` fails: the failed creation of `email` is not tried again (D5).
The host stops an instance without components and adds `email`: it starts (D6). An all-or-nothing change of an
`email` that had refused an update is put back: `email` stays Failed with its old object (D8). And five places
of the engine can, by reading, make an `email` at rest Failed for a cause that rule P3 does not have.
**The design** (read these first):
- Unit rules 3, 4, 17, 20, 54, 55, 60 (`lib/spec/rules/drasilib-as-a-unit.md`); P3, P8, P9, P12 and G9
  (`computation-graph.md`, same folder); register line 106 (`decisions.md`).
- `stop` of the unit model: only a Running component becomes Stopped; every other node stays as it is, with
  its failure, its objects, `stale` (the update that could not be built) and `toRun` (`aStopKeepsTheObjects`).
- `start`: a CreationFailed component that the program did not supply and that does not leave becomes Pending,
  whatever another component does. `toRun` comes from the definition (`aStartStartsWhatIsToRun`).
- `wantsRun`: the instance runs and the component is to run (`runsOnlyInARunningInstance`). `putBack`: a
  component with `failure == Update` gets `Recreate`, with the settings from before the change.
- `component_state.qnt`: `TRANSITIONS` has Stopped and Blocked to Failed, and `onlyAChangeOfAHostFailsAtRest`.
**This step** has two parts, by one engineer after the other. **You do part 4a only.** Part 4b is described
so that you know what follows; both change `ctl/switch.rs`.
- **4a, the instance**: tasks 1 to 4 and 9 to 11. Files: `rt.rs`, `lib/src/lib_core.rs`,
  `ctl/{drain,stop,states,handle_requests,event_loop,switch,to_run}.rs`, and
  `lib/src/graph/component/lifecycle.rs` for task 10.
- **4b, the put-back and the guard**: tasks 5 to 8. Files: `ctl/{open_change,switch,completion,start,shutdown,
  observations}.rs`, `operations.rs` for open point 4, `lib/src/graph/inspection.rs`,
  `lib/src/graph/component/lifecycle/model.rs`.
Both correct `lib/AGENTS.md`. **After it**: part 4b; D4 and the change back are steps in `lib/src/management/`.

## What is there
Read in the tree from before step 3 of these repairs; nothing was run. Step 3 is in your tree and changed
some of these files (a task says "Contended" where): find the functions by name, and read them again.
- **D1.** `Runtime::stop_all` (`rt.rs`) sends `Command::StopMembers`; `handle_command` (`ctl/event_loop.rs`)
  calls `instance_stops` and submits `HandleRequest::StopMembers`. From there it is the way of a stop of one
  component, `DrainReply::Stop`: `begin_drain` (`ctl/drain.rs`), then `begin_stop_reply` (`ctl/stop.rs`). For
  a Failed `email` no hook is due, so `acknowledge_stop` ends the failure (`acknowledge_stopped`,
  `cleared_by_stop` in `lifecycle.rs`). That is `requestStop`, not `stop`. `begin_stop_reply` also forgets a
  failure from before the request while `email` is still Stopping (`failure_stop`, `failed_before_stop`).
- **D2.** `begin_drain` calls `builds_again_after_a_stop` (`ctl/switch.rs`) for every `DrainReply::Stop`. For
  a component that is started it turns `Build::Failed` into `Build::Due`. Its comment names `requestStop`.
- **D5.** `DrasiLib::start_accepted` (`lib_core.rs`) returns when `start_parallel_components` fails, before
  `reconcile_for_startup`. But `Runtime::start_graph_components` leaves the retry of a creation that can pass,
  and a new object for a damaged one, to that reconciliation (`request_retry`, then `continue`).
  `start_pruning` is skipped too.
- **D6.** `stop_all` sends nothing when there are no members, so `instance_stops` (`ctl/to_run.rs`) is not
  called and `Graph::instance_runs` stays true. By reading, a request with no member is answered at once.
- **D8.** `Operations::plans_the_way_back` (`ctl/open_change.rs`) puts a changed component with an object that
  neither was switched nor took its settings in place into `stay`. An `email` that had refused an update
  before the change (`ObservedComponent::update_failed`) is among them.
- **D8, a second form**, by reading only: `email` has object 1 and refused the settings 2. A change to 3 has
  switched it, and `orders` fails. `is_exchanged_in_the_change` keeps object 1, and `complete_exchange`
  (`ctl/switch.rs`) brings it back Stopped, with no failure, and starts it as if it had the settings 2.
- **Failed at rest.** `publish_failed_at_rest` (`ctl/completion.rs`) has two callers: `fail_operation` (an
  `Operation::Reconfigure` at rest) and `complete_exchange` (a damaged object that comes back).
- `update` (`ctl/observations.rs`) calls `GraphInspector::publish` (`inspection.rs`), which gives the old and
  the new state to `record_published` (`lifecycle/model.rs`) in builds with `test` or `test-support`; the
  tests of `lib/tests/` have the second. `GraphRun::poll` (`engine/run.rs`) catches a panic of the controller,
  so a panic in `publish` does not fail a test by itself.
**The five places.** "No": by reading, no sequence of public calls reaches it from rest.
- (b1) `fail_operation`, the `Operation::Stop` of an exchange at rest (`advance_exchange`). No: no `stop` hook
  is due; only `wired`, `recover`, the time limit or a launch can fail. The model: `switch` is one step with
  no hook and cannot fail. Repair: open point 3.
- (b2) `fail_operation`, an `Operation::Start` that cannot be launched (`decide_start_members`). No: what can
  fail there are internal errors. The model: Starting, Stopping, Failed. Task 6.
- (c) `complete`, the branch of `stop_after_abort` with `slot.damage()`. No: a stop waits for a `Reconfigure`
  (`HandleRequest::ready`), and an aborted `Create` is not at rest. It would be cause 1 of P3. Task 6.
- (d) `complete`, a `Stop` that returned with `late_failure`. No: that needs an object that a cut stop left
  with the runner, and that one is Stopping. No model has it. Task 6.
- (e) `complete_retirement` (`ctl/operations.rs`). Yes, with a destructor that panics. Open point 4.
- (f) `cleanup` (`ctl/shutdown.rs`), two places. Yes. Cause 1 of P3. Task 7. `email` is Stopped. The host
  changes a setting that its object can take, and the hook `settings_changed` is held. `shutdown()` waits for
  it (`HandleRequest::ready`) until its limit, then `cleanup` cancels it. The launch answers
  `interrupted("reconfiguration cancellation")`, which damages the object.

## Tasks
### Part 4a
1. **A stop of the instance ends no error** (D1; `stop`). After it `email` is Failed with the same failure,
   and it is to run as before. A failure from before the stop, whose `stop` hook still runs, ends Failed as
   well. The answer of `core.stop()` does not name such a failure as one of the stop. A stop request for
   `email` alone ends the error, as today (`requestStop`). What a start of the instance and an own retry of
   the graph then do: tasks 9 and 10. Contended with step 3: `handle_requests`, `event_loop`.
2. **A stop of the instance builds nothing** (D2; `aStopKeepsTheObjects`). `email` is Stopped with its old
   object and `Problem::UpdateNotBuilt`, and the next start starts that object. Only a stop request for
   `email` alone builds again. Contended: none.
3. **The graph is told of every stop of the instance** (D6; `runsOnlyInARunningInstance`), also with no
   component. What a later change adds stays Stopped until the next start. Contended: `rt.rs`.
4. **A start does all of its work, whatever fails** (D5; `start`). When the start of `orders` fails, the
   failed creation of `email` is still tried again, and the pruning begins (a damaged object:
   task 9). Then the start answers `PartialStart` with every component that is failed at that moment, each
   named once (unit rule 4); an `email` that is built now is not named. A deadline that passed, a cancellation
   and a graph that is gone end the start at once, as today. Contended: `lib_core.rs`.
### Part 4a, three more tasks (decided by main from the open points of the draft)
9. **A start of the instance ends no error either** (`start` of the unit model: a Failed node stays as it
   is, and only a failed creation is tried again). `Runtime::start_graph_components` starts no Failed
   component and gives no damaged object a successor. The start names each of them (`PartialStart`, unit
   rule 4). A start request or a retry for that one component ends the error and replaces a damaged
   object, as today (G9, P9). Two tests assert the older way: turn each, and say in the report what it
   asserts now. `p3_a_start_of_the_instance_builds_a_new_object_after_damage`
   (`lib/tests/management/failures_and_ends.rs`) gets the name
   `p3_a_start_of_the_instance_leaves_a_damaged_component_failed`, with a tsv line for the older name;
   `early_query_activation_failure_is_visible_and_bulk_stop_allows_another_attempt`
   (`lib/src/graph/runtime/tests.rs`): change that ONE test function there and nothing else in that file.
10. **No retry of the graph while the instance does not run** (P8 with `wantsRun` of the unit model).
    `retries_by_itself` and `own_retry_due` (`lifecycle.rs`) are false for a Failed component while the
    instance does not run, so the graph is Settled there and no hook is called. The published graph must
    say whether the instance runs: find how `Graph::instance_runs` reaches a publication, and add the fact
    if it is not there. After the next start the retry is due again by the same rule, with the count that
    it had. Say in the report what `start()` answers for a component whose failure can pass.
11. **A stop request for a Failed component builds its new object again** (`requestStop` of the unit model
    clears `stale` for a Failed node whose failure is not a refused update). `builds_again_after_a_stop`
    (`ctl/switch.rs`) asks only if the component is started. After `stop_component("email")` of a Failed
    `email` with `Problem::UpdateNotBuilt`: Stopped, the new object is built and has its place, and the
    problem is gone.
### Part 4b, another engineer after you (not yours)
Tasks 5 to 8 of the draft: a put-back builds a component anew that had refused its update (D8), the five
places that can make a component at rest Failed for another cause, and the guard for rule P3.
**`lib/AGENTS.md`**, in the same change. 4a: "only `retry_component`, a stop of the running component or a
newer definition builds again" and "a stop request, and a retry [...] only acknowledges the failure" (not a
stop of the instance); "unless a stop was requested since" (for that component); "Instance startup
(`DrasiLib::start`) reports ..." and "Bulk startup reports ..." (the reconciliation follows also after a
failure of the sweep); the sentences on a start of the instance and a damaged object (task 9), on the
graph's own retries (task 10: "The graph's own retries of one component stop at ..."), and on what builds
again (task 11).

## Decided for you
- "D8 is in `controller/open_change.rs`"; D1, D2, D5, D6 "are repairs of the start and the stop of the
  instance" (`plan.md`, stage 6, item 14, "14c").
- "A start of the instance sets "to run" from the definition [...] and a stop of the instance leaves it"
  (`choices.md`, "The repairs in the engine (plan 8.2)", pick 2).
- "the next step in `controller/completion.rs` adds a check in the code under test that every change from
  Stopped or Blocked to Failed comes through the one function, and judges each of the five on the model"
  (`choices.md`, "Failed at rest in the code", pick 1).
- The two causes and no third: register line 106. A new cause would be a change of the rule.
- Decided by main for this part:
  - A start of the instance ends no error (task 9): the unit model says so, and the stop of the instance
    would otherwise be undone by the next start. The damaged object too.
  - The graph retries nothing by itself in an instance that does not run (task 10), and goes on after the
    next start.
  - A stop request for a Failed component builds again (task 11): the unit model says so.
  - `Command::StopForShutdown` stays as it is: a shutdown leaves no failure in the model.
  - You may change the ONE test function of task 9 in `lib/src/graph/runtime/tests.rs`.

## Not in this step
- D3 (closed), D4 and D10 (called D7 in `plan.md`): `lib/src/management/`. D9, a creation that had failed
  before the change: the two models differ, for the owner.
- `lib/src/management/`, the replay and `unit_runs/` (`main` takes each `#[ignore]` and each row of `DIFFERS`
  away), `graph-runner/`, `graph-flow/`, `ctl/data_flow.rs`, `ctl/data_flow/logged.rs`, `ctl/deploy.rs`, every
  model and every rules page.

## Tests
Fixtures. Engine: `Shop` in `ctl/tests/open_change.rs` (its component is `big-orders`; `opens`, `applied`,
`puts_back`, `gets_a_live_setting`, `states_from`), and `lib/src/test_fixtures/scripted.rs` (`graph_source`,
`graph_reaction`, `graph_edge`). Public: `Scripts` with `builder`, `started`, `settle`, `state`,
`starts_without` (`lib/tests/support/scripted_instance.rs`) and a definition with `orders` and `email` only.
"P": a permanent error, so that no retry of the graph comes between.
4a, public, in `lib/tests/management/to_run.rs`:
- `u1_a_stop_of_the_instance_leaves_a_failed_component_failed`: `email.fail_step(1, ..)` (P), `core.stop()`;
  Failed, the same cause in `needs_fixing()`.
- `u1_a_stop_during_a_failure_leaves_it_on_record`: `email.hold(Hook::Stop)` after the failed step (P),
  `core.stop()`, release; Failed. `stop`.
- `p9_a_stop_of_one_component_still_ends_its_error`: the same with `stop_component("email")`; Stopped, no
  finding. `requestStop`.
- `u1_a_stop_of_the_instance_keeps_an_update_that_was_not_built`: `email.fail_next(Hook::Initialize, ..)` (P),
  a change, `core.stop()`, `core.start()`; one object works before and after, `UpdateNotBuilt` stays.
  `aStopKeepsTheObjects`.
- `u1_what_is_added_after_the_stop_of_an_empty_instance_does_not_start`: start and stop with no component, add
  `email`; Stopped, no `start` hook; the next start runs it. `runsOnlyInARunningInstance`.
- `u1_a_start_that_fails_still_tries_a_failed_creation_again`: `retryLimit: 0`,
  `email.fail_next(Hook::Initialize, Error::retryable(..))` and `orders.fail_next(Hook::Start, ..)` (P);
  `starts_without(&core, &["orders"])`, and `email` has a second object. Second case: `email` fails again,
  both are named. `start`, unit rule 4.
4a, engine, a new file `ctl/tests/instance_stop.rs`:
- `u1_a_stop_of_no_member_stops_the_instance`: `stop_members` with an empty map; then a component is added
  that is to run, and it stays Stopped. D5 has no engine test: its cause is in `lib_core.rs`.
- `u1_the_two_stops_end_a_failure_differently`: `stop_members` leaves Failed, a stop by the handle ends it.
4a, for the tasks 9 to 11, public, in `lib/tests/management/to_run.rs` (task 11: in `active_and_staged.rs`):
- `u1_a_start_of_the_instance_leaves_a_failed_component_failed`: `email.fail_step(1, ..)` (P), `core.stop()`,
  `core.start()`: `PartialStart` names `email`, no `start` hook, Failed with the same cause; then
  `start_component("email")` runs it. `start`, G9.
- `u1_no_retry_of_the_graph_in_an_instance_that_does_not_run`: `retryLimit: 2`, a failure of `email` that
  can pass, `core.stop()` before the first retry (hold the hook that fails, so that no sleep decides):
  `settled`, Failed, no further hook; after `core.start()` the graph retries and `email` runs. P8.
- `u6_a_stop_of_a_failed_component_builds_the_new_object_again`: a Failed `email` (P) whose new object
  could not be built; `stop_component("email")`: Stopped, two objects in all, `UpdateNotBuilt` is gone.
These tests of today must pass unchanged: `u1_a_failure_ends_in_a_stopped_instance_and_nothing_starts`
(`until_its_way_out.rs`), `u6_a_stop_of_a_component_that_runs_builds_the_new_object_again`
(`active_and_staged.rs`), `u6_an_object_that_had_failed_comes_back_without_its_failure`,
`u6_a_damaged_object_comes_back_failed` (`ctl/tests/open_change.rs`).

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label e4a-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/e4a/`. While you work use `cargo check --locked -p drasi-lib -p drasi-test-graph --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: `lib/src/lib.rs` still allows it for the whole crate, so a clean compile proves nothing. Before
  your first change and after your last one run
  `cargo rustc --locked -p drasi-lib --lib --message-format=short -- --force-warn dead_code --force-warn unused_imports --force-warn unused_variables 2>&1 | grep "warning: " | sed -E 's/:[0-9]+:[0-9]+: / /' | sort > <a file in your scratch folder>`
  and compare the two files (`comm -13 before after`): every line that is new is yours to remove, and what
  only the removed code called goes with it. Give both counts in the report.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -p drasi-test-graph -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  Your new tests 20 times in a row: `cargo nextest run --locked -p drasi-lib -E 'test(/u1_|p9_a_stop_of_one|u6_a_stop_of_a_failed|instance_stop/)' --stress-count 20`.
  The random runs once more from another seed: `DRASI_RANDOM_SEED=200 cargo nextest run --locked -p drasi-test-graph --test random_runs`.

## Report (final message, at most 30 lines)

First: for each of D1, D2, D5, D6 and the tasks 9 to 11 what a host reads now (the answer of the call, the state and the cause). Then each test whose assertion you changed, and what the random runs of `components/test-graph` needed (a check that became weaker or stricter is named with its reason). Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 220 minutes.
