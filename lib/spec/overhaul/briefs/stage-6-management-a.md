# Stage 6, management repairs, step A: the requests

YOUR TREE IS A COPY: `<work>/.overhaul/trees/wn/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=4 NEXTEST_TEST_THREADS=4` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. Your share is 4 processors, also for
repeated runs: never run more than 4 test programs at once.
Your name for messages and labels is `s6-mgmt-a`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- Step B, at the same time: `src/management/pruning.rs`, `src/management/pruning/tests.rs`,
  `rt/driver.rs`, `rt/handle.rs`, `rt/open_change/steps.rs`, `tests/management/keeping_ends.rs`, and the
  bullet "Orphan pruning" of `lib/AGENTS.md`. Change nothing there.
- One engineer works in the engine: `src/graph/runtime.rs`, `src/lib_core.rs`, `ctl/drain.rs`,
  `ctl/stop.rs`, `ctl/states.rs`, `ctl/handle_requests.rs`, `ctl/event_loop.rs`, `ctl/switch.rs`,
  `ctl/to_run.rs`, `src/graph/component/lifecycle.rs`, `tests/management/to_run.rs`,
  `failures_and_ends.rs` and `active_and_staged.rs`, and one OTHER test function of
  `src/graph/runtime/tests.rs`. Change nothing there.
- One engineer writes `tests/management/unit_replay*` and `unit_runs/`. Change nothing there.
- A finished step that is not in your tree changed `ctl/data_flow.rs`, `ctl/data_flow/logged.rs`,
  `ctl/deploy.rs`, `src/graph/component_stores.rs` and `ctl/tests/logged.rs`. Change nothing there.
- Your files: `src/lib_core/api.rs`, `rt/prepare.rs`, `tests/management/drasilib_unit.rs`,
  `tests/management/until_its_way_out.rs`, the one test of task 4, the file of `name_is_held` (task 9),
  `lib/spec/overhaul/deleted-tests.tsv`,
  and the sentences of `lib/AGENTS.md` that tasks 6 and 7 name. If a task cannot be done without another
  file, tell `main` first. (Paths are from `lib/`; `rt/` is `src/management/runtime/`, `ctl/` is
  `src/graph/engine/controller/`.)
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## What this step is
**You do step A only** (below: "The cut"). Steps B and C are other engineers' work; they are described so
that you know what is beside you.
The example: an instance has the source `orders` and the reaction `email` (component 0 and component 1 of
`lib/spec/drasilib_unit.qnt`). Its configuration store keeps. Paths are from `lib/`. `rt/` is
`src/management/runtime/`, `ctl/` is `src/graph/engine/controller/`.
### Today: five things are not as the design says
- D4. `email` refused an update and is Failed. `retry_component("email")` gives an internal error. The model
  (`requestRetry`) answers RefusedRequest (U4, rule 17).
- D7. A component failed in its start or its work, and the new object for its next settings could not be
  built. A definition changes the settings back. In the model (`accept`) it stays Failed; the code builds a
  new object.
- The name. The removal of `email` is kept: its clean-up failed for good. A later request that adds a new
  `email` is refused. It must be accepted and wait.
- The owner. The owner of the data of `email` is recorded after `email` can write. When the instance ends in
  between, the next one never erases that data (U7, rule 49).
- `watch()` does not tell the end of the orphan clean-up.
### The cut: three steps, one engineer each
- **A, the requests** (2 h): D4, the name, `watch()`. Changes `src/lib_core/api.rs`, `rt/prepare.rs`, tests in
  `tests/management/{drasilib_unit,until_its_way_out}.rs`, and one old test (open point 1). Can start now.
- **B, the owner first** (3 h): the first half of 14b. Changes `src/management/pruning.rs`,
  `src/management/pruning/tests.rs`, `rt/{driver,handle}.rs`, `rt/open_change/steps.rs`,
  `tests/management/keeping_ends.rs`. Can start now, beside A.
- **C, what begins again** (4 h): the revision of 14b, 9c, and D7. Changes `src/management/pruning.rs`,
  `rt/{handle,update_planning}.rs`, `rt/tests/open_change/applied.rs`,
  `tests/management/{drasilib_unit,keeping_ends}.rs` and files of the engine (open points 2 and 6). After A, B
  and the engine repairs. If it is too long, D7 is a step of its own.
- A and B share only `lib/AGENTS.md`: A changes the sentence on kept removals, B the bullet "Orphan pruning".
  Main merges.

## What is there
### D4, a retry after a refused update
- `DrasiLib::retry_component` (`src/lib_core/api.rs`) lets every CreationFailed or Failed component through.
  `decide_start_members` (`ctl/start.rs`) answers `StartOutcome::StartFailed` with the failure of the update.
  `refusal()` in `api.rs` makes RequestRefused only of `GraphError::RequestRefused`, so the host gets an
  internal error.
- `requestRetry` refuses last. Before that it accepts CreationFailed, Failed for another cause, and `stale`.
  So a component whose update was refused, and whose later new object could not be built, CAN be retried.
- `ObservedComponent::update_failed()` tells a refused update, and `Fix::ChangeDefinition` has the right
  words. `lib/AGENTS.md` is right already: "a refusal is terminal, so a retry request is refused".
### D7, a change back
- In the committed runs it is component 0, `orders`, not `email`: best effort, run 0 (failed start,
  `Activation`) and run 23 (failed work, `Processing`); all-or-nothing, run 0 (failed start). It failed, a
  best-effort change gave it settings 2, `stage` failed (`stale`), and the change back to 1 came.
- What `accept` says when the settings change back to those of the object:
  - CreationFailed: Pending, built again. Failure `Update`: `Recreate`, a new object
    (`aLaterDefinitionReplacesTheFailedObject`). The code does the same for both.
  - Failure `Activation` or `Processing`: `NoUpdate`, stays Failed, `stale` goes. The code gives a new object.
- `lib/AGENTS.md` ("built anew without asking the failed object", "the object is lost at least") speaks of an
  object that refused its update, and agrees with the model. On the other two failures it says nothing.
- The cause has two halves. (1) `Basis::plan_updates` (`rt/update_planning.rs`): `needs_new` is true for every
  Failed component, so there is always an update. (2) The engine. When the driver sends no update,
  `preview.rs` in `ctl/reconcile/` compares the topology of the graph (settings 2) with the new one (settings
  1), sees a changed definition, and plans an update of its own. That one gives a new object too. So a repair
  in the management alone changes nothing that a host sees.
- The journal needs no change. `replaced_operations` (`src/management/journal.rs`) closes the update to
  settings 2 when a later best-effort entry changes the settings, also without a plan.
- `plan_updates` takes the settings "from before" from the pending update. After 1, 2 (not built), 3 (not
  built), these are settings 2, and the object has 1. So the driver does not know what the object has (by
  reading; `Settings` in `ctl/staged.rs` is in the graph only).
### The name of a kept removal
- The cause is `check_compiled_component` (`rt/prepare.rs`). The graph has the old `email` and the accepted
  configuration does not, so the holder is not `managed`: "component name `email` is already held by component
  …". `NameTaken` (`one_entry` in `api.rs`) is not the cause.
- The claim "in a definition it waits" is true only when ONE definition removes the old `email` and adds the
  new one (`t3_a_name_is_free_when_the_component_has_left`, `tests/management/until_its_way_out.rs`). A later
  definition goes the same way as `add_reaction` and is refused too.
- `Basis::applied` has the kept removals: `Driver::settle_realization` puts them there (`keeps`). The engine
  then sees `gives_its_name_again` (`ctl/event_loop.rs`) and answers that the change waits; `Driver::realize`
  sets `waits_for_a_clean_up`. `retry_component("email")` finds the old one.
- The WHOLE change waits then (open point 3). The unit model has no such request (`sendable`).
### The owner record (`src/management/pruning.rs`)
- `OwnerRecord` is a set of component IDs, with no revision. Each persistent store that the configuration
  declares has one for the instance (scope `owner-record`).
- Two tasks write it. `run` writes at each start, after the graph is reconciled (`start_pruning`,
  `src/lib_core.rs`). `record_changes`, the recorder, begins with the first start; for each accepted change it
  waits until the driver has carried it out, and then writes. So both write after `email` could write.
- `Pruner::halt` (`Management::close`) aborts both tasks and writes nothing more: **the cause of the first
  finding of 14a.** A component that is added just before a shutdown is not in the record.
  `next_instance_with_data` (`tests/management/keeping_ends.rs`) goes round it with a stop and a start. A
  failed write is logged at debug level and not tried again before the next change.
- `persistent_stores` uses the store that the graph has bound. A store that is not bound yet it builds itself,
  and it closes it after the work. `update_records` is the one path of a write, under the lock `records`;
  `whole` takes what has begun to its end.
- `Driver::realize` (`rt/driver.rs`) carries a configuration out: first the shares of the isolation groups
  (`push_shares`), then the graph (`reconcile_components`). `LiveOwners::of_committed` has the owners of both;
  a child instance records nothing (`owns_configuration`). An all-or-nothing change goes to the graph in
  `gives_the_change` (`rt/open_change/steps.rs`).
### `watch()` and 9c
- `DrasiLib::watch` (`api.rs`) waits for the publications of the graph and for the status of the management.
  `status_of` reads the orphan clean-up too, but nothing waits for a change of it: **the cause of the second
  finding of 14a.** `Management::pruning()` (`rt/handle.rs`) gives the missing receiver.
- 9c: a new process does not empty the store of a component whose pending update loses its data. The test
  `u5_a_new_process_empties_the_store_of_a_component_that_begins_again` (`rt/tests/open_change/applied.rs`) is
  ignored for it. `ComponentStore::open` (`src/graph/component_stores.rs`) empties nothing, and `close(true)`
  erases only what this process has open.

## Tasks
### Step A
1. `retry_component` of a component with `update_failed()` gives `DrasiError::RequestRefused` with
   `Fix::ChangeDefinition`, and nothing is asked of the graph. When the publication names a new object that
   could not be built, or an old one that could not be disposed, the retry goes through as today. So does
   the retry of a component whose object a panic damaged (`ObservedComponent::is_damaged`): it is built
   anew, as today.
2. A request that adds a component under the name of a kept removal is accepted, whether it is an `add_`
   request, a merge or a whole definition. It waits until the old one has left: the engine holds the
   whole change that brings the new one, as it does today for one definition that removes and adds.
   The holder of the name leaves
   when `Basis::applied` has it and the proposal does not. A name whose holder stays is refused as today.
3. `GraphControl::check_new_component` (`src/graph/engine/identity.rs`, for requests with no compiled
   definition) refuses too. Report which public request reaches it with a kept removal; do not change it.
4. `failed_retirement_retains_the_actual_owner_for_deprovisioning` (`src/graph/runtime/tests.rs`) asserts the
   refusal today. It says the new behaviour, also at its end (open point 1).
5. `watch()` gives a status for each change of the orphan clean-up.
6. `lib/AGENTS.md`, kept removals: a later request, `add_` or definition, is accepted, and the change that
   brings the new component waits until the old one has left.
7. `start_component` of a component with `update_failed()` whose object is not damaged gives
   `DrasiError::RequestRefused` with `Fix::ChangeDefinition`, and nothing is asked of the graph. The model:
   `requestStart` of `lib/spec/drasilib_unit.qnt` ("After a failed update it is refused: that object is
   not started again"). The test `u4_a_start_request_for_the_failed_component_fails_with_the_update_failure`
   (`tests/management/drasilib_unit.rs`) asserts the older answer: turn it and name it
   `u4_a_start_request_after_a_refused_update_is_refused`, with its line in `deleted-tests.tsv` for the
   older name. Correct the "# Errors" part of the rustdoc of `start_component` and of `retry_component`, and
   the sentence of `lib/AGENTS.md` on a start request for such an object: the engine still answers
   `StartOutcome::StartFailed` to a start that reaches it, and `DrasiLib` refuses the request before.
8. Report, and change nothing for it: what an all-or-nothing change does that adds a component under the
   name of a kept removal.
9. The third step of the repairs in the engine, which is in your tree, left two marks of this fault
   ("finding 23"): the ignored test `t3_a_later_change_adds_a_component_again_whose_removal_is_kept`
   (`tests/management/until_its_way_out.rs`) and the case that the random runs leave out in `name_is_held`
   (`components/test-graph/tests/random_runs/`). Take the `#[ignore]` off, and take the case back into the
   runs if that is a small change; if it is not, say in the report what it needs.
10. Known, and NOT yours: `t3_a_removal_after_a_stop_that_panicked_in_a_switch` in the same test file
    fails about 7 times in 100 with "the retry did not end". Its engineer repairs the cause in the engine
    now. Change neither that test nor `Runtime::retry_component`, and do not count its failure as yours;
    name every other test that fails even once.
## Decided for you
- `choices.md`, "The third step of the repairs in the engine (plan 8.2): the cut and six picks", pick 3: a new
  component under the name of a kept removal waits, also with `add_`.
- `choices.md`, "The keeping ends at an object of the program (stage 6, step 14): eight picks". Pick 3: the
  owner is recorded before the component can write. Data in a store that was declared only after the point
  stays there. Pick 4: the erasure stays in the background after `start`. Pick 5: the record gets the revision
  at which the settings last changed, and a next instance whose stored entry is older makes the component
  begin again.
- `plan.md`, stage 6, item 14: the same for 14b. Item 9: 9c needs the engine and comes after its repairs.
- Decided by main for this step:
  - The old test in `src/graph/runtime/tests.rs` (task 4): you may change that ONE test function there, and
    nothing else in that file. `src/graph/runtime.rs` itself is another engineer's.
  - What waits for the name: the whole change, as the engine has it. No change of the engine in this step.
  - A start request after a refused update is refused, as the retry is (task 7): the model says so.
  - A damaged object keeps its way of today (tasks 1 and 7): a start or a retry by a person replaces it.
  - D7 (a change back) is not in your step: it needs the engine.

## Not in this step
- `tests/management/unit_replay.rs` and `unit_runs/`: main takes the rows D4 and D7 and their `#[ignore]`
  away. D1, D2, D5, D6 and D8. Any model or rules page, `graph-runner/`, `graph-flow/`.
- In A and B: the engine, `src/graph/{runtime,instance,component_stores}.rs`, `src/lib_core.rs`.

## Tests
### Step A
`Scripts` and `Script::fail_next` make the failures; the errors are permanent.
- `u4_a_retry_of_a_component_that_refused_its_update_is_refused` (`drasilib_unit.rs`, with `refused_update`):
  RequestRefused with `ChangeDefinition`, no hook is called, still Failed. `requestRetry`.
- `u4_a_retry_builds_the_object_that_the_next_definition_could_not_build` (`drasilib_unit.rs`): refused, then
  a definition whose object fails in `initialize`, then a retry: Running. `requestRetry`, the case `stale`.
- `t3_an_added_component_waits_for_the_name_of_a_kept_removal` (`until_its_way_out.rs`, with `running`,
  `changes`, `is_clean_up`): `stop` of `email` fails for good; once with `add_reaction`, once with a later
  definition. Accepted; one object; after `retry_component("email")` the new one is Running. T3.
- `u7_watch_tells_the_end_of_the_orphan_clean_up` (`drasilib_unit.rs`, a persistent store from
  `tests/support/`): `watch()` alone, with no other change, gives a status whose `orphan_cleanup.is_done()`.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-mgmt-a-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-mgmt-a/`. While you work use `cargo check --locked -p drasi-lib -p drasi-test-graph --tests` and only the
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
  Your new tests 20 times in a row: `cargo nextest run --locked -p drasi-lib -E 'test(/u4_|t3_|u7_watch/)' --stress-count 20`.

## Report (final message, at most 30 lines)

First: for each repair what a host reads now (the error value, or the state and the cause). Then the public request that reaches `check_new_component` with a kept removal, and what an all-or-nothing change does that adds the name of a kept removal. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 150 minutes.
