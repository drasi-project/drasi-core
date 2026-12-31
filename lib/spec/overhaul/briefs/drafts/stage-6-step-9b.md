# Stage 6, step 9b: the driver applies an open change
"Rule n" is a rule of `lib/spec/rules/drasilib-as-a-unit.md`. "AoN" is all-or-nothing. `rt/` is
`lib/src/management/runtime/`, `mgmt/` is `lib/src/management/`, `ctl/` is `lib/src/graph/engine/controller/`.
`[step 8: ...]` marks what the graph's half gives, in the words of its brief; its code has the real names.

## What this step is
Example: `orders` -> `big-orders` -> `email`; `big-orders` keeps its data in the store `disk`. A host gives
`big-orders` a new setting, adds `audit` and removes `email`, with `.all_or_nothing(limit)`.
**Today** the change stays open and only a put-back ends it. **After this step** the driver has the new
objects prepared, applies the change in one step, ends it, then removes `email`. A failure puts it all back.
**The design**: rules 18 to 23, 33, 34, 52 to 61. In the models: `unit_change.qnt` has `stage`, `beginApply`,
`update`, `endChange`, `failsTheChange`, `putBack`, `timeLimit`, `withdraw`, `canRetire`; `drasilib_unit.qnt`
has `beginApply`, `canEndChange`, `endChange`, `canRemove`, `putBack`, `newInstance`.

## What is there
### The driver
- `rt/open_change.rs` holds the open change, `OpenState`. Its `Phase` has `Preparation` and `PuttingBack`, and
  none for the apply. `prepare_and_apply` is empty; only `Driver::follow_accepted` (`rt/driver.rs`) calls it.
  A change that the driver learns of by a later read (`refresh_committed`, after a lost answer of the store)
  reaches `opened` and never `prepare_and_apply`.
- `Driver::put_back` writes the put-back to the store and then only adopts it: no graph has to go back today.
  `complete_put_back` marks every operation of the put-back complete at once, because "the graph never had the
  change". That is untrue once an apply has begun. `put_back_what_is_open` does it for a new process.
- `CommittedConfiguration::for_the_graph` (`mgmt/store.rs`) gives the configuration from before while a change
  is open. Its readers: `rt/{driver, update_planning, basis, handle}.rs`, `mgmt/{pruning, creation}.rs`.
  During the apply the graph has the new settings AND what the change removes: neither configuration.
- `ManagedCreationCheck::check` (`mgmt/creation.rs`) checks every build against `for_the_graph`, so a staged
  build would be checked against the wrong configuration. The trait `CreationCheck`
  (`lib/src/graph/engine/specification.rs`) does not say for which configuration a build is.
- `reconcile_active` makes types, bindings and resources and awaits `GraphControl::reconcile_components` in
  the turn. The preparation needs the same, from the change's configuration.
- `updates_in_use` keeps the updates of the open change out of `current.pending_updates`. The arm of the
  graph's notices in `Driver::run`, `update_bindings` and `complete_ready_updates` see only that list.
- `finish_ready_updates` waits, inside a turn, until components that begin again have left Starting.
  `losing_their_store` and `drop_replaced_value_updates` run only when a best-effort change is adopted.
- When `adopt_committed` sees the mark cleared at the same revision, it publishes no new status. So
  `ManagementStatus::open_change` would stay set, and `idle` and `settled` read it.
### The store
- `end_change` exists (`mgmt/memory.rs`, `mgmt/journal.rs`); no driver code calls it. It clears the mark,
  closes the updates that the change replaces, leaves the erasures pending, and can be repeated.
- The mark (`StoredConfiguration::open`) is only a revision, with no phase. An entry never changes.
  `complete_updates` works while a change is open and marks single updates of it complete.
- `journal::reversal` writes the put-back with `Loss::None` for every component.
### The graph, `ctl/launch.rs`
A new object is not started before its update is complete in the store and confirmed. At a switch that loses
data the store of the component is emptied first; the mark comes after.
### Left by the older draft of step 9 (its numbers; today; what is left; the models)
- Task 5, prepare, ask, apply: an empty function; tasks 1 to 4; `stage`, `beginApply`. Point 3: decided.
- Task 6, put back what was applied, with point 6, what was switched: the store's half; task 6 and open point
  1; `putBack`, and none for a new process with data.
- Tasks 7 and 8, the end and the removals: the store's method has no caller, and the erasures wait in the
  entry; task 5; `endChange`, `canRemove`, `canRetire`.
- Task 11, a notice is the reason: `PutBackReason::Failed` is there and unused; task 6; `failsTheChange`.
- Point 5, isolation: refused until stage 9. Point 9, new values: open point 3; in no model.

## Tasks
1. **The preparation begins.** After every way in which the driver learns of an open change, also after a lost
   answer of the acceptance, the graph has it, with bindings, types and resources from the change's
   configuration. The running graph keeps the one from before. The call answers "when the graph has taken it,
   not when the work is done" `[step 8: the call to open]`.
2. **No turn waits for the graph's work.** "All is prepared", "applied", a failure and "ended" are events in
   `Driver::run`, beside the time limit and the commands `[step 8: these notices]`. A notice of a change that
   is not open any more does nothing. No turn of an open change waits in `finish_ready_updates`.
3. **The apply.** When all is prepared, the state has a new phase and the graph is told to apply `[step 8: the
   call to apply; the configuration changes in one step before the first switch, and never during a build]`.
   Also while stopped. From then on the updates of the change are the driver's work: each is marked complete
   and confirmed, so that its object can start. Each reader of `for_the_graph` gets what is right in this
   phase: no start removes `email`, and no pruning erases the data of `audit`.
4. **The check of a build** uses the change's configuration for a build of the change, and the one from before
   for a build of the running graph (open point 8).
5. **The end, then the removals.** At "applied" the driver calls `end_change`. Only when the store has it: the
   status has no `open_change`, `settled` says `Applied`, the graph ends the change `[step 8: the call to end;
   kept objects are disposed]`. Then `email` goes, its data is erased, resources that only it used are
   released, and readers of a removed component are restarted. `losing_their_store` and
   `drop_replaced_value_updates` have their effect here too. A lost answer of `end_change` is read first.
6. **A failure puts back.** The first failure that the graph tells becomes `PutBackReason::Failed` `[step 8: a
   failed build, a failure with the new settings, a refused update in place, an old object whose stop used up
   its retries]`. The store has the put-back first, then the graph goes back `[step 8: the call to put back; a
   switch back needs no build]`. The limit and a withdrawal do the same, in both phases. `complete_put_back`
   completes an operation only when the graph never had it, or has carried it out.
7. **Shutdown and a new process.** A shutdown in either phase leaves the mark `[step 8: it disposes both
   objects]`. A new process puts an open change back, and finishes the removals of one that has ended.
8. **The texts are true.** These say today that a change is not applied yet: in `mgmt/request.rs` the module
   header and the doc of `ChangeRequest::all_or_nothing`; in `lib/src/lib_core/api.rs` the doc of `apply` and
   the comment in `status_of`; in `lib/AGENTS.md` the two bullets on an open AoN change; in
   `rt/open_change.rs` the header and the docs of `prepare_and_apply` and `complete_put_back`; the docs of
   `for_the_graph`, `Basis::current`, `Management::committed_updates` and `Management::status`; a comment in
   `mgmt/pruning.rs`. No `allow` of step 8 that names this step is left.

## Decided for you
The first is from `lib/spec/overhaul/plan.md` (stage 6, step 9), the others from `choices.md` beside it.
- "it must not wait for the graph inside a turn of the driver". "The mark is cleared when the change is
  applied, before its removals begin". A new process "puts back every change that it finds open, and finishes
  the removals of one that it finds closed".
- "A put-back is written to the store first; the graph goes back after it". No question to a running object is
  added: "An object that refuses its new settings when the change is applied is a failure with the new
  settings, and the change is put back".
- "A staged build that waits for a part holds its change open". (One that is Blocked does not: 59.)
- "A changed component whose creation had failed is built at the apply, with the settings of the change". "A
  resource that a change removes is released with the removals, last". The restart that DrasiLib adds for a
  reader of a removed component "belongs to the removals".
- "a put-back erases no data". A switched component that loses its data "lost it at the switch, and the switch
  back follows the same answer, so it begins again" (rule 61). An earlier update that is not complete stays
  pending through the change and a put-back; "the end of an applied change closes what it replaces".
- Still refused: `replace`, `begin_again`, another kind under one name, a used resource that would be built
  again, and isolation until stage 9. The limit counts from the acceptance, also while stopped.

## Not in this step
Tests while data flows: step 12b. The graph's half: step 8. An object of the program: 11. Isolation: stage 9.

## Tests
### Tests of today that change
`changed()` with `opens(HOUR)` in `rt/tests/open_change.rs` has nothing absent, so it is now applied at once.
The tests there and in `rt/tests/open_change/{put_back, refused}.rs` need a change that stays in preparation:
a gate in a build, or a part absent in both `big-orders` and `audit`. No assertion gets weaker.
`lib/tests/management/unit_change.rs` mostly uses the absent `vault`: correct its header, and see open point
7. `lib/tests/management/open_change.rs` writes the journal itself and stays. `Kept`
(`rt/tests/open_change/kept.rs`) learns to refuse `end_change` and to lose its answer.
### Of the driver, in a new `rt/tests/open_change/applied.rs`
- `u5_an_applied_change_clears_its_mark`: `anAppliedChangeIsWhole`; the status has no `open_change`.
- `u5_removals_begin_after_the_end`: `removalsAreLast`; `email` runs until the store has the end.
- `u5_a_refused_end_removes_nothing`, `u5_a_lost_answer_of_the_end_is_read`: rule 34.
- `u5_the_driver_answers_during_an_apply`: no wait inside a turn (plan.md); a gate in a start, then a status.
- `u5_a_withdrawal_puts_back_in_each_phase`: `aWithdrawalPutsTheChangeBack`; after the end `ChangeNotOpen`.
- `u5_the_limit_puts_an_apply_back`: `everyOpenChangeHasATimeLimit`; paused clock.
- `u5_a_change_with_a_lost_acceptance_is_prepared`: `anOpenChangeNeverRests`.
- `u5_a_stopped_instance_applies_a_change`: `beginApply` and `canEndChange` of `drasilib_unit.qnt`.
- `u5_a_start_during_an_apply_removes_nothing`: rule 34; `email` and the data of `audit` stay.
- `u5_a_refused_put_back_is_tried_again_during_an_apply`: the store first, then the graph.
- `u5_a_switched_component_begins_again_after_a_put_back`: rule 61; one that keeps its data keeps it.
- `u5_a_new_process_puts_a_half_applied_change_back`: rule 56; a crash between two switches.
### Through the public API (group 2 of the older draft of step 10), `lib/tests/management/unit_change.rs`
- `u5_an_applied_change_ends_as_applied`: `anAppliedChangeIsWhole`; also with a Blocked new component (59).
- `u5_a_build_that_fails_puts_the_change_back`: rules 20, 33; the reason has `big-orders` and the cause.
- `u5_a_start_that_fails_puts_the_change_back`: `aFailureWithTheNewSettingsPutsTheChangeBack` (55).
- `u5_an_old_object_that_cannot_stop_fails_the_change`: rule 55.
- `u5_nothing_reaches_the_graph_meanwhile`: `nothingIsAppliedWhilePreparing` (58); a gate in the build.
- `u5_an_unbuilt_component_gets_its_old_settings`: rule 58.
- `u5_a_component_that_failed_before_does_not_fail_the_change`: `anEarlierFailureDoesNotFailTheChange` (55).
- `u5_an_added_component_waits_for_its_change`: `aNewNodeWaitsForItsChange` (57).
- `u5_a_removal_is_last`: `removalsAreLast` (34).
- `u5_a_new_process_finishes_the_removals_of_an_applied_change`: rule 56.

## Open points for main
1. **How does a put-back know what was switched?** A crash between two switches leaves a mix. No model has
   this with data: `unit_flow.qnt` has no new process. In each choice `reversal` must carry the loss.
   (a) Your thought, a record "the apply has begun" before the first switch: a new field and method in each
   store. It does not say which: all that lose data begin again, also those not switched (against "a put-back
   erases no data"), or none.
   (b) The completion marks of the open entry: no new form. They are read before the put-back closes them.
   Gap: after a crash between the emptying and the mark, the old object has an empty store.
   (c) A mark before the switch of each component that loses data: a new form, and one write for each. A crash
   between the two makes one component begin again that was not switched.
   (d) In one process the graph says it `[step 8: which were exchanged]`; a new process needs (b) or (c).
2. **A reconcile during the apply** (a start, `Command::Reconcile`, the driver's retry): (a) none until the
   end; (b) one with a third configuration, the change plus what it removes; (c) step 8's graph handles it.
3. **New reference values at a start in the apply.** `use_values` puts them into the one from before
   (choices.md: "A start during an open change", before 9b). (a) the same; (b) into both; (c) none are taken.
4. **The store refuses `end_change`**; the driver retries. May the limit still put it back? (One model step.)
5. **A resource of the change cannot be created.** `PutBackReason::Failed` names only a component. (a) It is
   an absent part, and the limit ends it; (b) it puts back and names the component that needs it.
6. **A failed staged build that can pass.** The model puts back at the first failure. Step 8's brief tells a
   failure "before the graph's own retry", but not clearly for a build.
7. **`needs_fixing` while `big-orders` waits for `vault`.** The model's `needsFixing` lists the absent part;
   `u5_an_open_change_is_changing` expects none.
8. **The check of a staged build**: (a) `CreationCheck::check` is told which configuration; (b) the graph gets
   the check with the call that opens the change. Both touch step 8's code.
9. **A damaged object that comes back** goes from Stopped or Blocked to Failed: the owner's open question.
10. **The survey** counts 6 tests and 700 lines for all of step 9, with an ask; no ask is needed now.
