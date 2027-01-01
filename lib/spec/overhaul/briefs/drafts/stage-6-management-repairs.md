# Stage 6: three repairs in the management, and the owner records (14b)

## What this step is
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
   could not be built, or an old one that could not be disposed, the retry goes through as today.
2. A request that adds a component under the name of a kept removal is accepted, whether it is an `add_`
   request, a merge or a whole definition. It waits until the old one has left. The holder of the name leaves
   when `Basis::applied` has it and the proposal does not. A name whose holder stays is refused as today.
3. `GraphControl::check_new_component` (`src/graph/engine/identity.rs`, for requests with no compiled
   definition) refuses too. Report which public request reaches it with a kept removal; do not change it.
4. `failed_retirement_retains_the_actual_owner_for_deprovisioning` (`src/graph/runtime/tests.rs`) asserts the
   refusal today. It says the new behaviour, also at its end (open point 1).
5. `watch()` gives a status for each change of the orphan clean-up.
6. `lib/AGENTS.md`, kept removals: a later request, `add_` or definition, is accepted and waits.
### Step B
7. Before any component of an accepted configuration can write, its owner is in the record of each persistent
   store of that configuration. In `Driver::realize` this is before `push_shares` and before
   `reconcile_components`. It holds at the first start and at a change in a running and in a stopped instance.
   For an all-or-nothing change it is before the graph gets the change (`gives_the_change`).
8. The write goes through the one path (`update_records`, the lock, `whole`). When the record has the owners
   already, nothing is written. A store that the graph has not bound yet is closed again before the graph
   opens it. After `halt` no such write begins
   (`shutdown_waits_for_the_owner_record_task_and_no_store_opens_after_it` still passes).
9. The recorder only takes out what has left, when nothing of it is left, as today.
10. The three cases hold:
    - *A crash between the acceptance and the build.* The next instance has `email` in its configuration and
      records it. An owner that wrote nothing leaves the record at the next run.
    - *The keeping has ended.* `email` was added only in memory. Its owner is recorded all the same, and the
      next instance erases its data in the background after `start`.
    - *A put-back.* The owner of what the change had added is an orphan, and goes as one.
11. The stop and start in `next_instance_with_data` goes away.
12. `lib/AGENTS.md`, the bullet "Orphan pruning": who records, and that it is before the first write. The
    sentence "a partition holding admitted writes … is kept" is older than `choices.md`, "An orphaned
    partition with admitted writes that nobody read is erased": make it true.
### Step C
13. The owner record has for each component the revision at which its settings last changed. It is written
    with the owner, before a component with the new settings can write.
14. A new instance compares. When the revision on record is later than the one that the stored configuration
    can have for that component, the component begins again: its data is emptied before its first build, and
    then the record gets the revision of now. The next instance uses the numbers after the point a second
    time, so the record must be rewritten. A component whose settings did not change keeps its data.
15. 9c: a new process empties the store of a component whose pending update loses its data, for a best-effort
    update and for a put-back, in the same way as task 14. The ignored test runs (rule 56).
15b. Two more ways in which an erase is written as done and nobody did it (by reading, the review of 8.2-open; P10,
    unit 13). (a) An all-or-nothing change only adds `audit`, and the process ends after its apply: the store has no mark
    that the apply began (`rt/open_change.rs`, near 107), so the new process puts the change back and erases nothing,
    although `audit` has written. (b) In an isolation group the erase is written (`rt/driver.rs`, near 915) before the
    answer of the child is looked at (near 921).
15c. When the graph refuses the pass that brings a removed component back for its erase, the error is only in the log,
    and the erase stays open for the next program (8.2-open). `orphan_cleanup` of the status says it.
16. D7: a change back to the settings of a component that failed in its start or its work makes no update and
    no new object. "The new object cannot be built" goes from the list, the old failure stays. After a refused
    update it is built anew, as today. `lib/AGENTS.md` says both.

## Decided for you
- `choices.md`, "The third step of the repairs in the engine (plan 8.2): the cut and six picks", pick 3: a new
  component under the name of a kept removal waits, also with `add_`.
- `choices.md`, "The keeping ends at an object of the program (stage 6, step 14): eight picks". Pick 3: the
  owner is recorded before the component can write. Data in a store that was declared only after the point
  stays there. Pick 4: the erasure stays in the background after `start`. Pick 5: the record gets the revision
  at which the settings last changed, and a next instance whose stored entry is older makes the component
  begin again.
- `plan.md`, stage 6, item 14: the same for 14b. Item 9: 9c needs the engine and comes after its repairs.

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
### Step B
`KeptStore` keeps the configuration; `on_disk` (RocksDB) and `Told` of `keeping_ends.rs` hold data.
- `u7_the_owner_is_recorded_before_the_component_can_write` (`pruning/tests.rs`, `Faulty` and `owners` there):
  `email` is held in its first hook; the record has its owner. At the first start and at an addition. Rules 46
  and 49.
- `u7_data_of_a_component_added_just_before_the_end_is_erased` (`keeping_ends.rs`): add with the word that
  ends the keeping, write, shut down at once; the next instance erases it. `newInstance`, rule 49.
- `u7_a_crash_before_the_build_leaves_nothing_behind` (`keeping_ends.rs`, `KeptStore::of` for the copy): the
  next instance has `email`, and after its removal the clean-up finds nothing of it.
- `u7_a_change_that_is_put_back_leaves_no_owner_behind` (`pruning/tests.rs`). `putBack`.
### Step C
- `u7_a_component_whose_stored_settings_are_older_begins_again` and
  `u7_a_component_with_unchanged_settings_keeps_its_data` (`keeping_ends.rs`, `on_disk`, `Keep::Count`); a
  third instance keeps the data of the second. Choices, pick 5; `onlyARemovedComponentLosesItsData`.
- `u4_a_change_back_to_the_settings_of_a_failed_component_leaves_it_failed` (`drasilib_unit.rs`): a failed
  start and failed work, best effort and all-or-nothing, and the chain 1, 2, 3, 1. `accept`.
- `u4_a_change_back_after_a_refused_update_builds_anew` (there too).

## Open points for main
1. **The old test in `src/graph/runtime/tests.rs`** asserts what step A repairs. May A change that one test,
   beside the taken `runtime.rs`? Else it stays red.
2. **D7 needs the engine.** Smallest change: the preview (`ctl/reconcile/preview.rs`) counts a Failed
   component whose object has the proposed settings, and did not refuse them, among those that stay (the set
   `stay`), and `ctl/reconcile/commit.rs` forgets its switch. `plan_updates` must then send no update for it;
   it must learn from the graph what the object has. Choices: (a) in step C; (b) with the engine step of D8.
3. **What waits for the name.** The code holds the whole change; `AGENTS.md` and pick 3 say the new component
   waits. No model decides. Choices: (a) the whole change, and the sentence is corrected; (b) only the new
   component: a change of the engine (`ctl/event_loop.rs`). Also open: an all-or-nothing change that adds it.
4. **The record cannot be written.** No source says what comes then. Choices: (a) the change is not carried
   out until the record is written, with the error in `status`; (b) only the components that use that store
   wait; (c) a warning, and the component runs. (c) breaks pick 3 of step 14.
5. **A store that is not bound yet** is opened for the record, closed, and opened again by the graph, at each
   first start. Choices: (a) take that cost; (b) the graph records when it has opened it (the engine).
6. **Who empties the data in step C.** Smallest change: `ComponentStore::open` gets a word "begins again" and
   calls `erase_owner` before `create_indexes`, and the update at the first build carries it. The 9c test
   reads the `ComponentState` of the component, which must go too. Not confirmed: which file of `ctl/` hands
   it over (`data_flow.rs` or `launch.rs`?).
7. **Which revision the next instance compares with.** The store has one revision for the whole configuration,
   none for each component. Choices: (a) the revision of the configuration (`last_on_disk`): enough, because
   every change after the point has a later one; (b) a revision for each component in the stored form.
8. **A start of a component that refused its update.** `requestStart` says RefusedRequest. The code gives the
   failure of the update, `AGENTS.md` says so, and
   `u4_a_start_request_for_the_failed_component_fails_with_the_update_failure` asserts it.
9. **A Running component whose new object could not be built, and a change back.** `accept` says `NoUpdate`.
   The code plans an update with a new object, by reading. In step C with D7?
10. **A panic in `settings_changed`.** The object is damaged and the update failed. Today a retry builds the
    component anew; task 1 refuses it. The models have no damage. Choices: refuse, or leave this one case.
11. **Where the task text and the code differ.** D7 (and D4, best effort run 26) is `orders`, not `email`. "In
    a definition it waits" holds only for one with both halves. No test that waits 30 seconds was found.
