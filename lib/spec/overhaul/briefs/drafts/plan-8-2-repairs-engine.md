# Plan 8.2, repairs, part 2: the engine
"The page" is `.overhaul/reports/d82-causes.md`; its patches are `.overhaul/scratch/d82/patches/A` to `O`.
`ctl/` is `lib/src/graph/engine/controller/`, `rec/` is `ctl/reconcile/`. A model action without a file name
is in `lib/spec/component_state.qnt`. `[step 8: ...]` marks a place that stage 6, step 8 changes.

## What this step is
Example: `orders` -> `big-orders` -> `email`; `big-orders` keeps its data in the store `disk`.
**Today** the user stops `email` while a change is carried out, and the graph starts it again (finding 1). The
random runs (`components/test-graph/tests/random_runs/`) found 20 faults, most of them in the engine.
**The design**: rules P5, P8, P9, P12, P13, T1, T3, W3, G9, UF5 of `lib/spec/rules/computation-graph.md`, and:
- `toRun`, one field for each component. `requestAdd` sets it from `AUTO_START`. The start requests set it
  (`requestStart`, `...Again`, `...Damaged`, `...Blocked`, `...Unbuilt`), the stop requests clear it
  (`requestStop`, `...Failed`, `...Damaged`, `...Blocked`, `...Unbuilt`). `settle`, `fails` leave it.
- `canAutoStart` and `canRetryStart` need `toRun`. What is active is to run (`activeHasItsInputs`).
- `requestCleanupAgain` keeps the failure, `toRun` and `retire`. `stopReturnsOf` gives Failed when a failure
  is on record. `settle` leaves a Failed component Failed. `requestRemove` is valid in every state.
- `unit_change.qnt`: `switchedNode` keeps `toRun` over an exchange; `updateDue`, `needsNew`: which update.
**This step makes** (1) "to run" one fact, (2) failures that stay until their own way out, (3) changes that
wait for an operation, (4) a stopped reader that keeps its object, (5) no error of a change for a clean-up
that failed. **The next step**: the random runs without the left-out cases; plan.md 8.2 (d), (e) stay open.

## What is there
**The holders of "to run".** No place holds what the user asked last. Five hold a part:
- H1 `Graph::deferred_activation` (`lib/src/graph/engine.rs`, made in `engine/builder.rs`): a user's stop AND
  the graph put a component in it, so nobody can tell the two apart (1, 14, 17). [step 8: both files]
- H2 `Operations::pending_auto_start` (`ctl/operations.rs`): the queue of starts (`PendingActivation`).
- H3 `Switch::to_run` (`ctl/switch.rs`): whether the new object starts after the exchange. [step 8: switch.rs]
- H4 `ObservedComponent::lifecycle_requested` (`lib/src/graph/component/lifecycle.rs`, public): set by a start
  and by a stop. The page does not name it. [step 8: lifecycle.rs]
- H5 `lifecycle_policies[id].auto_start` of the snapshot: read together with H1 as "is to run".
**Every place that reads (r) or writes (w) them**, with its decision. * = [step 8: look again]
- `ctl/handle_requests.rs`: `HandleRequest::begin` w H1 (a stop puts in, a start takes out);
  `Operations::is_to_run` r H1 H2 H5 (is a stop of a waiting component valid, P9).
- `ctl/start.rs`: `begin_selected_start` w H4, r H1 H5 (which members a start selects); `decide_start_members`
  r H1 H5, w H2 (start now, wait, or NotRequested).
- `ctl/additions.rs`: `advance_additions`, with `eligible`, r H1 H2, w H2 (may a queued start begin; 11).
- `ctl/stop.rs` `begin_stop_reply` w H2 H4, `ctl/drain.rs`* `begin_drain` w H2 (takes the start away).
- `ctl/completion.rs`*: `withdraw_start`, `fail_operation` w H2 (it is taken back); the end of a Start w H4.
- `ctl/operations.rs`*: `forget` w H2 (it is gone); `publish_next_steps` r H2 (`due_starts`, for `settled`).
- `ctl/switch.rs`*: `switch_to`, `starts_after_switch`, `retry_new_object`, `begins_to_stop` w H3 (the new
  object is to start); `switch_stays_at_rest` w H3 (a person's stop in the exchange); `is_to_run_after_switch`
  r H3 (is a stop valid); `is_settled` r H2; `stops_without_exchange`, `goes_on_after_its_sender` r H3, w H2
  (start again after a wait); `complete_exchange` r H3, w H2 H4 (start it or leave it Stopped; 12).
- `ctl/event_loop.rs`*: `ReconcileComponents`, the loop over `activation`, r H4, w H1 H2 (start what ran at
  the plan; 1, 14, 17); `Reconcile`, `Start`, `AutoStart` (tests only) w H1 H2, r H4 (the same for a direct
  request); `CompletedUpdates` r H1 (does the update count as complete); the end condition of the loop r H2.
- `rec/execute.rs`* `execute`: after the commit w H1 (`defer_activation`: create, replace, restart);
  `waiting_starts` r H2, w H1 H2 (keeps a start, for `plan.replace` only; 11); users of a new resource and
  later starts r H1 H5, w H2 H4 (who starts after the change).
- `rec/commit.rs`* `commit_desired` r H1 H5, w H1 H4 (does a new object start; a removal takes out).
  `rec/realize.rs`* `update_component` r H1 H5 (does the new object of a Failed one start).
- `ctl/observations.rs` w H4 (first value). `engine/registry.rs`* `publish` r H1 (gives it to the driver).
- `lib/src/graph/runtime.rs`*: `start_graph_components` r H5 (what a start of the instance starts); `stop_all`
  w H1 (all, by `StopMembers`); `stop_component` r `due_starts` (is a stop of a waiting one valid).
- [step 8: its new `ctl/open_change.rs` has that loop (`activate`) and more uses; search each name again]
- Outside the engine: `Driver::realize` (`lib/src/management/runtime/driver.rs`) computes `activation` from
  H1, H4, H5 and `running`, and always sets `defer_activation`; `graph_converged` (`runtime/definitions.rs`)
  and `components/host-sdk/tests/common/management.rs` read H4.
**Other causes** (from the page; by reading, all still there):
- 3, 4: `Runtime::retry_component` (`runtime.rs`) sends a stop request when a `stop` failed;
  `begin_stop_reply` then removes `failed_before_stop`. 5: `stop_instance` (`rec/waits.rs`) clears each
  failure it meets.
- 7: `acknowledge_stop` (`ctl/stop.rs`) and `withdraw_start` clear `waiting_for`. 9: `Runtime::stop_component`
  only acknowledges the failure of a damaged object.
- 10: `publish_next_steps` counts no start before it is queued; `Runtime::start_again` has the same gap.
- 2: `settle_exchanges` (`rec/waits.rs`) waits only for updates and switches; `execute` then answers
  `OperationInProgress`. 15: `preview_with_updates` (`rec/preview.rs`) takes each one built `beside` out of
  `restart`. 18: between `prepare_owned` and `commit_desired` an updated component can begin its `stop`.
- 16: `Places::follow` (`ctl/data_flow.rs`) forgets the input of a stopped reader when `disconnect` succeeds.
  Third sighting: `holds_starts` (`ctl/switch.rs`) is true for a switch whose `stop` has failed.
- Task 5: `Driver::realize` makes an error of each report that did not commit, in `status.error`;
  `DrasiLib::settled` then answers "could not be applied". [step 8: driver.rs]
**The patches on this tree** (dry run on a copy, in their order; nothing was built). [step 8: again]
- A, C, D, G, H, I, J, L, M, N: the place is as the patch expects. E, O: `graph-runner/`, not here.
- B: one part fails, in `complete_exchange` (`is_to_move`, `has_its_place` are new). K: the part in
  `preview.rs` fails, at `restart.retain` (`beside`, `loses_its_port` are new).
- F: its only part fails: `DataFlow::follow` is now `Places::follow(running, wanted, inputs, waiting)`.
**The kit** (`random_runs/`) keeps the runs away from the faults in `findings.rs`: `without_the_findings` (1,
2, 7, 9), `is_left_out` (3, 5, 8, 11, 14, 15), `ends_with` (4, 5, 12, 17, 18, 20), `is_given_up` (2),
`never_goes_on` (20), `takes_no_live_setting` (6), `the_retries_end` (10). Also in `run.rs`, the text "is
already held by component" (2), and in `checks.rs`, "Finding 7 again".

## Tasks
In this order. Each task takes `#[ignore]` off its tests and their cases out of the places of the kit named
above.
1. **"To run" is one fact (1, 7, 9, 11, 12, 14, 17).** True after it:
   - One field for each component says whether it is to run, and nothing else does. H1 and H3 are gone. H2 may
     stay as the queue of starts that are due, but it never decides whether a component is to run.
   - Only what the models name changes the field. A wait, a failure, an exchange or new settings do not.
   - Each place listed above that decides a start reads the field then, not at the plan (`canAutoStart`). So a
     stop during a change wins (1, 14, 17), and a reader with both senders back starts (11).
   - After an exchange the new object starts if the component is to run, also when it was Failed (12:
     `switchedNode`). When it lost its place and keeps its data, the error stays (UF5).
   - A stop of a component that waits leaves it Blocked with its cause (7: `requestStopBlocked`, W3).
   - A stop of a damaged component is carried out: not to run, a new object is built, and it stays Stopped (9:
     `requestStopDamaged`). For an object of the program see open point 7.
   - A component whose creation failed for good is still to run. A word of a request starts it
     (`requestCreateAgain`).
2. **A failure stays until its own way out (3, 4, 5, 10).** True after it:
   - A retry of a failed `stop` or `dispose` calls the hook again and changes nothing else: the removal goes
     on (3), and the first failure is told after it (4) (`requestCleanupAgain`, `stopReturnsOf`).
   - When the sender of a Failed component leaves or comes back, it stays Failed (5: `settle`).
   - `settled` never answers between a failure and the new start that the graph will make (10: `retryStart`,
     `graphWillAct`), nor inside `Runtime::start_again` (`requestStartAgain`).
3. **A change meets an operation that goes on or has failed (2, 15, 18, rare failure of 20, third sighting).**
   - A change of a component that starts or stops, also a removal, waits for that operation and is then
     carried out. No `OperationInProgress` ends it (2: `requestRemove`).
   - A reader built `beside`, whose sender leaves in the same change, is stopped and Blocked (15: `settle`).
   - When a component of an update loses its place before the commit, the change looks at its state again: a
     Failed one gets a new object, any other gets the settings (18, 20: `needsNew`, `updateDue`).
   - No change waits for an exchange whose `stop` has failed for good. A removal then stays accepted and
     pending, and calls no hook by itself ("Decided for you").
   - Check that `readers_to_hold`, `conflicts`, `decide_start_members`, `StartMembers` stay right.
4. **A stopped reader keeps its object each time its sender leaves (16).** The flow remembers the input also
   when the reader has no place, so the return is no new connection (P5, K2). [step 8: `data_flow.rs`]
5. **A clean-up that failed is no error of the change (3).** A report whose only failures are of a `stop` or a
   `dispose` does not reach `status.error`. With retries left the graph is Changing (P12); without them it is
   Settled and names the clean-up (`CleanUpFailed`, P13). Any other failure stays an error. Check every reader
   of `status.error` in `lib/src/lib_core/api.rs` and `driver.rs`.
6. **The words follow.** Correct what is no longer true in `lib/AGENTS.md` and in the head of `findings.rs`.

## Decided for you
- "'To run' as one fact for each component, as in the model, in place of the four places that hold a part of
  it today", by one engineer, after step 8 (plan.md, 8.2 (b)).
- **A removal does not call a clean-up again that failed for good** (choices.md, plan 8.2): it "is accepted
  and kept"; the graph calls `stop` again only at a retry request, a stop request or a shutdown, "and the list
  of what needs fixing names the clean-up until then". For patch N:
  - N is one condition, `&& !self.stop_failed.contains(&index)`; its place is now `has_begun_or_is_ready`. It
    only ends the wait.
  - No line of N calls the clean-up. But without the wait the removal reaches `stop_instance`
    (`rec/waits.rs`), which `execute` calls for `plan.remove`, which launches the hook. Prevent that.
- "A report whose only failure is a `stop` or a `dispose` is no error of the change" (plan.md, 8.2 (c)).
- 19 is no fault. 13 and the first two sightings: `.overhaul/briefs/plan-8-2-repairs-runner.md`. The test of a
  finding is right when a rule or a model says what it asserts; the page names it (choices.md, plan 8.2).
- A start or a stop for a component that waits "answers at once and only records whether the component is to
  run. A second stop of a Blocked component is refused". The code tries again only what can pass (choices.md,
  44).
- A reader whose sender comes back "starts again as the same object" (choices.md, 37). "A word of a request is
  a request to build again, as a retry is" (choices.md).

## Not in this step
- `graph-runner/`, 13, 19, the first two sightings; a change of a model or a rule.
- The failure of the test of 20 that nobody explained (plan.md 8.2 (c2)). If you see it, keep the output.
- Absent resources in the runs, the logged graph (plan.md 8.2 (d), (e)), new words of the API.

## Tests
In `random_runs/findings.rs`; each exists. "Passes": it passed on the page without a repair.
- Task 1: `p9_a_stop_during_a_change_is_carried_out` (1): the stop wins (`requestStop`).
- `w3_a_reader_without_its_sender_is_blocked_after_a_stop` (7): it stays Blocked (`requestStopBlocked`).
- `p9_a_stop_of_a_damaged_component_is_carried_out` (9): Stopped, with a new object (`requestStopDamaged`).
- `p5_a_reader_starts_again_when_both_senders_are_back` (11): it starts again (`canAutoStart`).
- `uf5_a_place_lost_in_a_switch_is_told` (12): not Stopped without a cause (UF5, `switchedNode`).
- `p9_a_change_does_not_start_what_the_user_stopped` (14): it stays Stopped (`canAutoStart`).
- `p9_a_second_build_does_not_start_what_the_user_stopped` (17): the same after a build that failed once.
- Task 2: `t3_a_removal_goes_on_after_a_stop_that_failed` (3): a retry keeps the removal. It needs task 5 too.
- `p13_a_failure_is_still_told_after_a_stop_that_failed` (4): the first failure is told (`stopReturnsOf`).
- `p13_a_failure_is_still_told_after_the_sender_left_and_came_back` (5): Failed stays Failed (`settle`).
- `p12_a_graph_that_tries_a_component_again_is_not_settled` (10): Changing till the start (`graphWillAct`).
- Task 3: `t3_a_removal_during_a_change_is_carried_out` (2): no removal is given up (`requestRemove`).
- `p5_a_reader_that_keeps_its_old_object_is_blocked` (15): the reader waits for its sender (`settle`).
- `g9_a_place_lost_during_a_live_change_is_told` (18): the change goes on and the error is told (`needsNew`).
- `p12_a_start_with_a_live_setting_that_waits_comes_to_a_rest` (20, passes): run it often (`updateDue`).
- Task 4: `p5_a_stopped_reader_keeps_its_object_each_time` (16): the second leave too (P5, K2).
- `t1_a_live_setting_of_a_failed_component_is_accepted` (6, passes): only `#[ignore]` and the cases go (T1).
- `p12_a_live_setting_of_a_blocked_reader_comes_to_a_rest` (8, passes): the same (P12).
New, in `lib/tests/management/`:
- `t3_a_removal_calls_no_clean_up_that_failed_for_good`: no hook is called, `settled` gives no error,
  `CleanUpFailed` is named, and a retry ends the removal (`requestRemove`, `requestCleanupAgain`).
- `p12_a_removal_whose_stop_can_pass_is_changing`: `settled` gives no error, and `orders` goes (P12).
- `p9_a_start_after_a_failure_has_no_rest_between`: `settled` waits for the start (`requestStartAgain`).
In `lib/tests/management/drasilib_unit.rs`: `b6_begin_again_reaches_the_data_after_a_failed_creation`. By the
model the one fact ends its cause: H1 still holds `big-orders` from the change whose creation failed. (By
reading, not by a run.) Its last request may still fail: open point 9.

## Open points for main
1. **Size.** Tasks 1 to 3 share `event_loop.rs`, `rec/waits.rs`, `rec/execute.rs`, `switch.rs`, `runtime.rs`.
   (a) One engineer. (b) Two, one after the other: task 1, then 2 to 5. (c) Task 4 or 5 apart (`data_flow.rs`,
   `driver.rs`); but task 1 also changes `driver.rs`, the test of 3 needs task 5, and all share the kit.
2. **The start of the instance.** Your task says that only a start and a stop request change "to run". In
   `drasilib_unit.qnt` the action `start` sets it from `AUTO_START` for each component
   (`aStartStartsWhatIsToRun`), and `stop` of the instance leaves it. Today `stop_all` records a stop for
   each. (a) As that model; the engine then needs "the instance runs" too (`wantsRun`), now only in the
   driver. (b) As the task says.
3. **A removal and a new addition under the same name.** `disposed` gives `NO_COMPONENT` and `requestAdd` sets
   `AUTO_START`: it does not survive. No source found on both in one change: (a) the same; (b) it survives.
4. **A component that a change adds, or that waits.** The model: `AUTO_START` at the addition, then
   `requestStartUnbuilt`, `requestStopUnbuilt`, `requestStartBlocked`, `requestStopBlocked`. Confirm that this
   holds with step 8 while the change is open (`requestAddWithChange`, `awaitsChange`).
5. **A change of `autoStart` itself.** `AUTO_START` is a constant in the models. Today it can start a
   component. (a) It leaves "to run". (b) It sets it, as an addition does.
6. **A retry of a Failed component that the user stopped (14).** `requestRetry` of `drasilib_unit.qnt` keeps
   `toRun`, so it ends Stopped. The code (`start_again`) and the kit (`wants_after_a_retry`) start it. (a) As
   the model. (b) As the code.
7. **A damaged object of the program.** `requestStopDamaged` builds a new object; the graph can build only
   from a factory (`ReconcileComponents`). P9 has no exception. (a) Refuse the stop, with its fix. (b) Not to
   run, stay Failed. (c) Dispose it, wait for a new object.
8. **The kept removal.** Today the commit is one for the whole change; the model speaks of one component. The
   rest of the change (a) goes on, or (b) waits with it. And what finishes it: `stop_again` (`rec/waits.rs`)
   looks only at components of the new definition.
9. **The b6 test** ends with `retry_component("big-orders")` and expects Ok. `DrasiLib::retry_component`
   refuses it when nothing failed (`NotNeeded`; P9). (a) Take these lines out. (b) Accept such a retry.
10. **6, 8 and 20 pass already.** Does this step take their `#[ignore]` and cases away (as drafted), or `f4`?
11. **H4** is public. (a) It goes. (b) It becomes "to run". (c) It keeps its own meaning. No source found. The
    model has `NotToRun` (`problemsAt`); the code does not publish it.
12. **Findings without an exact model action.** 16: only P5, K2 and choice 37. 2, 18, 20, third sighting: a
    step of the model is whole, so it knows no "operation in progress"; only `requestRemove`, `updateDue`,
    `needsNew` give the result. Task 5: only P12, P13.
13. **The page and the code disagree**: `DataFlow::follow` is `Places::follow`; the page does not name H4; B,
    F and K do not apply; cases are left out in `run.rs` and `checks.rs` too.
