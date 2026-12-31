# Plan 8.2, repairs in the engine, step 2: failures and changes that meet an operation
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
**This step makes** (A) failures that stay, and a component that runs only while the instance runs; (B)
changes that wait for an operation, and a reader that keeps its object. **The next**: plan.md 8.2 (d), (e).
## What is there
**Part A**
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
**Part B**
- 2: `settle_exchanges` (`rec/waits.rs`) waits for switches and updates only. `execute_reserved`
  (`rec/execute.rs`) then answers `OperationInProgress` for a component that starts or stops.
- 15: `preview_with_updates` (`rec/preview.rs`): `restart.retain(..)` takes out each one built `beside`.
- 18, 20: `execute_reserved` calls `prepare_owned`, then stops, then `commit_desired`; no wait between, and a
  component of the update can begin its `stop` there. `update_component` (`rec/realize.rs`) does read the
  state when it gives the settings (`updateDue`, `needsNew`).
- Third sighting: `holds_starts` (`ctl/switch.rs`) is true for a switch whose `stop` has failed, through
  `has_begun_or_is_ready`; `advance_exchange` leaves such a one out. So a change waits for ever.
- 22: `HandleRequest::validate` (`ctl/handle_requests.rs`) answers `StaleGeneration` when the object has
  changed. `complete_exchange` (`ctl/switch.rs`) moves only the requests that are queued already. A stop that
  is still in the channel, or a handle taken just before, is lost, and the component runs on.
- 16: `Places::follow` (`ctl/data_flow.rs`) drops an input when `disconnect` succeeds, as for a stopped reader
  with no place. `comes_back` and `returns` find a sender that is back by the inputs held.
- 21: a reader that had not begun to read the `orders` that is back gets a new object when `orders` leaves
  again. That one cannot be built, and the old one runs on without the sender.
- The kit (`components/test-graph/tests/random_runs/`): `without_the_findings` (2), `is_left_out` (3, 5, 15),
  `ends_with` (4, 5, 18, 20, 21), `is_lost_in_an_exchange` (22), `is_given_up` (2), `never_goes_on` (20),
  `the_retries_end` (10); in `run.rs`, `finding("finding 2", ..)`; in `checks.rs`, the skip `is_back` (16).
- `open` (`ctl/open_change.rs`) asks for `ComponentConstruction::External`. Outside tests I found one maker:
  the reading of a stored record with a `binding` (`management/change.rs`). An object of the program is a
  `Factory` (`application/supplied.rs`), so the check sees none.
- `DrasiLib::shutdown_inner` (`lib_core.rs`, "joining graph cleanup") and `Graph::dispose` (`graph/engine.rs`,
  "releasing rejected resources") each make an `OperationDeadline`. Between them are `InstanceGraph::shutdown`
  and `Entry::shutdown` (`graph/instance.rs`), which take no limit. `Graph::execute` makes a third.
**The patches on this tree** (a dry run of each alone, on a copy; nothing was applied or built)
- Fit: D (`rec/execute.rs`, `rec/waits.rs`), I (`rec/waits.rs`), N (its place is now `has_begun_or_is_ready`).
- F fails: `Places::follow` is different. H fails: `retry_component` now uses `end_failure`.
- K: 2 of 3 parts fail, in `rec/preview.rs`. L: only the part in `event_loop.rs` fits; it needs D and the lost
  `stopped_by_request`. M: the part in `waits.rs` fits, that in `execute.rs` does not. The others are done.
**The four files of the other engineer** (the store of a logged graph). This step changes:
- `rec/commit.rs`, part A: the loop with `before` in `commit_desired`, and the line `runs.alone.remove`. Part
  B, perhaps: a removal that is kept while the rest of its change is committed.
- `ctl/data_flow.rs`, part B: `Places::follow`, and what `returns`, `comes_back` and `has_input` read.
- `ctl/deploy.rs`, `rec/realize.rs`: no need found.
## Tasks
Each task takes `#[ignore]` off its tests in `findings.rs` and their cases out of the kit.
**Part A: failures that stay, and who runs**
1. **A failure stays until its own way out (3, 4, 5, 10).**
   - A retry of a failed `stop` or `dispose` calls the hook again and changes nothing else. The removal of
     `orders` goes on (3), and the first failure is told after it (4).
   - When the sender of a Failed component leaves or comes back, the component stays Failed (5).
   - `settled` never answers between a failure and its new start, also in `Runtime::start_again` (10).
2. **The last retry is waited for.** While the graph calls the last allowed `stop`, the component is not
   stalled: an open change is not put back, the graph is Changing, and `CleanUpFailed` is not told. When that
   call fails, the failure is told in all three places.
3. **A component runs only while the instance runs.** A start of `email` in a stopped instance is accepted:
   `email` is to run, no hook is called, and the answer says that the instance does not run (the word: open
   point 2). `Runs::alone` is gone. The start of the instance sets "to run" from the definition. A retry in a
   stopped instance starts nothing. A bare graph in a test runs as before.
4. **A clean-up that failed is no error of the change (3).** A report whose only failures are of a `stop` or a
   `dispose` does not reach `status.error`. With retries left the graph is Changing; without them it is
   Settled and names `CleanUpFailed`. Any other failure stays an error. Check each reader of `status.error`.
5. **A removal whose clean-up failed for good is kept.** It calls no hook by itself, and it does not hold the
   rest of its change. A retry request for the component ends it, also when the definition no longer has it.
6. **A new `autoStart` changes nothing at once.** It is read at an addition and at a start of the instance. No
   Running component is left that is not to run (`activeHasItsInputs`). See open point 3.
7. **The words follow.** The doc of `begin_again` says that after a creation that failed for good the graph
   builds and starts the object. `lib/AGENTS.md` and the heads of `to_run.rs` and `findings.rs` are true.
**Part B: a change meets an operation**
8. **A change waits for an operation that goes on (2, 18, 20).** A change of a component that starts or stops,
   also a removal, waits and is then carried out; no `OperationInProgress` ends it. When a component of an
   update loses its place before the commit, the change looks at its state again.
9. **No change waits for an exchange whose `stop` has failed for good** (third sighting). A removal is kept as
   in task 5; patch N alone lets `stop_instance` call the hook: prevent it. Check the users of `holds_starts`.
10. **A reader built `beside` whose sender leaves in the same change is stopped and Blocked (15).**
11. **A stop names the component, not the object (22).** A stop that meets the exchange stops the new object.
12. **A reader keeps its object each time its sender leaves and comes back (16, 21)**, stopped or running,
    also when it had not begun to read. The running one reads that sender again. The skip `is_back` goes.
13. **The check for `External` in `open`** goes or asks for the right thing (open point 6).
14. **One limit for a shutdown**, if main takes it here (open point 7). The instance hands its deadline
    through `InstanceGraph::shutdown` and `Entry::shutdown` to `Graph::dispose`; the test
    `shutdown_outcome_cleans_a_resource_once_multi_thread` then asserts one text.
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
## Not in this step
- A change of a model, a property or a rule. `graph-runner/`. Absent resources, the logged graph.
- The failure of the test of 20 that nobody explained, 1 in 60 runs (plan.md 8.2 (c2)): keep the output.
## Tests
In `findings.rs`, each exists and is ignored today. Part A:
- `t3_a_removal_goes_on_after_a_stop_that_failed` (3): a retry keeps the removal (`requestCleanupAgain`).
- `p13_a_failure_is_still_told_after_a_stop_that_failed` (4): the first failure is told (`stopReturnsOf`).
- `p13_a_failure_is_still_told_after_the_sender_left_and_came_back` (5): Failed stays Failed (`settle`).
- `p12_a_graph_that_tries_a_component_again_is_not_settled` (10): Changing till the start (`graphWillAct`).
Part B:
- `t3_a_removal_during_a_change_is_carried_out` (2): no removal is given up (`requestRemove`).
- `p5_a_reader_that_keeps_its_old_object_is_blocked` (15): the reader waits for its sender (`settle`).
- `g9_a_place_lost_during_a_live_change_is_told` (18): the change goes on, the error is told (`needsNew`).
- `p12_a_start_with_a_live_setting_that_waits_comes_to_a_rest` (20): run it often (`updateDue`).
- `p9_a_stop_during_an_exchange_is_carried_out` (22): the stop wins (`requestStop`).
- `p5_a_stopped_reader_keeps_its_object_each_time` (16): the second leave too (P5, K2).
- `g7_a_reader_with_its_old_object_reads_a_sender_that_is_back` (21): its records arrive (G7, P5).
New, in `lib/tests/management/`, all of part A:
- `t3_a_removal_calls_no_clean_up_that_failed_for_good`: no hook, no error of `settled`, `CleanUpFailed` is
  named, a retry ends the removal (`requestRemove`, `requestCleanupAgain`).
- `p12_a_removal_whose_stop_can_pass_is_changing`: `settled` gives no error, and `orders` goes (P12).
- `p9_a_start_after_a_failure_has_no_rest_between`: `settled` waits for the start (`requestStartAgain`).
- `u1_a_start_of_a_component_waits_for_the_instance`: no hook before the start (`runsOnlyInARunningInstance`).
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
## Open points for main
1. **The cut.** (a) Two steps, one after the other: part A, then part B, as drafted. A: `rt.rs`,
   `ctl/{to_run,handle_requests,event_loop,start,stop,operations,open_change}.rs`,
   `rec/{waits,execute,commit}.rs`, `management/{request,runtime/driver}.rs`, `lib_core/api.rs`,
   `lib_core/api/state.rs`, `status.rs`, `graph/component/lifecycle.rs`, the 22 tests, the kit. B:
   `rec/{waits,execute,preview}.rs`, `ctl/{switch,event_loop,handle_requests,open_change,data_flow}.rs`,
   `rt.rs`, perhaps `rec/commit.rs`, the kit. (b) One step. I propose (a).
2. **The word of the answer when the instance does not run.** No source names it. (a) A new variant of
   `Started`. (b) `Waiting` with a new `Problem`. (c) `Waiting` with no cause. (d) An error, but the request
   is accepted. With (b), `needs_fixing` must stay empty in a stopped instance
   (`u1_a_stop_of_the_instance_keeps_what_is_to_run`).
3. **`autoStart` of a component that stays: two sources disagree.** choices.md (5): it "sets "to run" to the
   new value at once, as the code does today", and it is on the owner's list. Your task (d): nothing at once.
   The models: `AUTO_START` is a constant. I drafted your task; choices.md (5) must then change.
4. **How a kept removal is told and held.** The commit is one for the whole change today, and `settled` waits
   for `status.applied`. No source says (a) that the change counts as applied while `orders` is kept, or (b)
   that a second mark tells it. Task 4 needs `settled` to answer, so (b) must not hold it either.
5. **Findings without an exact model action.** 2, 18, 20, 22, third sighting: a step of the model is whole, so
   it knows no operation in between. 16, 21: only P5, K2, G7, choice 37. Task 4: P12, P13. Task 2:
   `inProgress` for the status, which has the early answer of `tells_failures` too.
6. **The check for `External` in `open`.** (a) It goes: choices.md, stage 6 step 11b, (6): "no request gets
   there, because every change of the component but its removal is refused". (b) It asks `is_supplied`, as a
   guard. (5) there leaves it to this engineer. That the variant `External` itself goes is a wider change.
7. **One limit for a shutdown.** It shares no file with the other tasks (`lib_core.rs`, `graph/instance.rs`,
   `graph/engine.rs`). (a) Last in part B. (b) A small step apart, at any time. choices.md gives it to "the
   engineer who repairs that code". Open in both: whether "run cleanup" of `Graph::execute` counts in it.
8. **`StartMembers` still sets "to run"** for its members. The start of the instance and the driver's restart
   (`management/runtime/update_planning.rs`) use it. No model action sets it at a restart. Does it stay?
9. **Reports and code disagree.** A retry of a failed `stop` goes through `end_failure`, not `stop_component`.
   `Command::Policy` is in `event_loop.rs`, not in `commit.rs`.
