# Stage 6, step 6: the switch
Short names: `ctl/` is `lib/src/graph/engine/controller/`, `rec/` is `ctl/reconcile/`. [S5] marks a name that
comes from the report of step 5; it is not in the tree that this draft was checked against.
## What this step is
Example: `orders` -> `big-orders` -> `email`; `big-orders` keeps its data in the store `disk`. A definition
changes a setting of `big-orders`, and its component type says that the object is lost.
Today (`execute_reserved`, `rec/execute.rs`): pause, stop and dispose the old object, release resources,
commit, build, start. `email` gets nothing during the build. A build that fails leaves no object.
The design is rules 35 to 43, 50, 51 and 61 of `lib/spec/rules/drasilib-as-a-unit.md`, and these actions of
`lib/spec/unit_change.qnt`. Read both first.
- `apply`: the configuration is accepted first. `stage`: the new object is built beside the old one, and no
  state changes. A build that fails puts the component in `stale`; it is not built again by itself.
- `switchStop`: an active component whose new object is ready (`stopDue`) is stopped, with a drain.
- `switched`: when the component is at rest (Stopped, Blocked or Failed), the two objects change places. The
  return of the stop and the exchange are one operation: nothing runs between them, and then the component
  starts, if it is to run (`theOldObjectIsNotStartedAgain`).
- `discard`: the old object is disposed when the new one has started, or when the component is at rest and the
  graph will not start it (`switchSettled`, `theOldObjectIsNotDisposedEarly`). An object that a failure
  damaged is disposed at the switch itself (`keptAtSwitch`; H3).
- `requestRetry` of `lib/spec/drasilib_unit.qnt`: a retry takes a component out of `stale`; `stage` is due.
THIS STEP makes the switch and the new order, for best effort only. Step 5 made the staged place and the
build. Step 8 makes the open change, which keeps the old object and can put it back.
## What is there
- `rec/execute.rs` `execute_reserved`: `pause_reconciliation`, `stop_instance` for replaced, removed and
  restarted components (subscribers first), release of resources, `commit_desired`, `settle_retirements`,
  `realize_resources`, `realize`, `settle`, `resume`, start. A failure before the commit returns uncommitted.
- `rec/preview.rs` `ReconciliationPreview`: `replace` holds each component that gets a new object; `pause`
  holds each of them too. `begins_again` holds those that lose their data for a change of connections.
- `rec/commit.rs` `commit_desired`: a replaced component gets a new `InstanceSlot::declared`, a new
  `ComponentGeneration` and a new observed record (Pending). Its old slot goes to `retired_instances` with
  those of the removed components, and the task "destroy retired component" drops them.
- `ctl/launch.rs` `launch_guarded`: a `Start` applies a pending update first, with a long branch for a pending
  `Recreate`; `Stop` and `Dispose` call `Wired::disposed(leaves, erases, keeps)`.
- `ctl/data_flow.rs`: `Wired::disposed` closes the store first. `Mailbox::kept` notes the number of a disposed
  object so that the next `Wired::built` keeps the data. `Mailbox::gives_up_its_data` reads it too.
- `graph-runner/src/runner.rs` `Runner::built(id, object, keeps_data)`: called while the component has an
  object, it is the exchange. `object_gone` is not for an object that another one has replaced.
- `ComponentStore::open` (`lib/src/graph/component_stores.rs`) closes what was open first: one handle for each
  component, not for each object.
- `lib/src/status.rs` `Problem`: no word for this gap; the module says that a started component is never in
  the list. `lib/src/lib_core/api/state.rs` `is_changing` and `problems_at` read one published snapshot.
- `retry_component` (`lib/src/lib_core/api.rs`) answers `Fix::NotNeeded` for a component that did not fail.
  `ctl/event_loop.rs` (`Command::ReconcileComponents`) drops the retry request of such a component.
- [S5] `ctl/staged.rs`; `InstanceSlot::staged: StagedPlace`; `Operation::Stage`, `Operation::Discard` in
  `Operations::staging`. To call: `stage`, `discard`, `take_staged`, `clear_failed_build`, `open_store`.
- The older words: `ComponentUpdatePlan`, `ComponentUpdateMode` and `ComponentUpdateData`; `older_words` and
  `loss_in` (`lib/src/graph/engine/update_plan.rs`) translate them.
## Tasks
1. **The switch is one controller operation.** For a component that runs: stop with a drain, close the old
   object's store (`close(false)`), take the staged object, open its store, `Runner::built` as the exchange,
   start. The controller takes no other step for the component between the return of `stop` and the exchange;
   a start request that comes there starts the new object. `keeps_data` is true when the plan loses less than
   `Loss::Data`; else the component's own data is erased at the exchange, once, and it begins again.
2. **A component at rest.** Stopped, Blocked or Failed: no stop, the exchange at once. It starts only if it is
   to run. A component that failed goes to Stopped or Blocked, never straight to Starting.
3. **The facts of the old object do not pass over**: `damaged`, `stop_aborts`, `refused_update`,
   `taken_update`, `late_failure`, the failure, the retries. Its late completions change nothing.
4. **The disposal of the old object.** It waits in the staged place, stopped, and `discard` disposes it with
   `DisposeReason::Replacement` (its intent: open point 8): after the new object started, or when the
   component is at rest and the graph will not start it (also after its last own retry). A damaged one is
   disposed at the switch. This disposal closes no store and calls no `object_gone`: both are the new object's
   now. It publishes no state. A shutdown between the switch and the disposal disposes both.
5. **The new order of a change.** Accept, build beside, then for each component stop, exchange, start. A
   component that only waits for its new object is not paused. A failed staged build does not fail the change:
   the accepted configuration stays and the other components go on. A newer definition that arrives during the
   build disposes the older staged object and builds the newest. Removed components keep today's order.
6. **`stop` fails at a switch.** The component stays in Stopping with the failure, as today. The staged object
   waits (`noStagedObjectIsLeft` allows exactly this) and the switch goes on when a later `stop` returns.
7. **What a host reads.** A component whose new object could not be built keeps its state, and the list has it
   with the new problem, its cause and `Fix::Retry`. `retry_component` accepts it in any state, clears the
   failed build and builds again. The model also clears it at a stop of a running component (`requestStop`).
   Correct `status.rs`. The graph is Changing while a staged build, a switch or a disposal is due.
8. **The older words go out of `drasi-lib`.** The plan is `UpdatePlan` everywhere:
   - `plan_by_loss`, `ManagementResourceResolver::plan_update` (`lib/src/management.rs`) and
     `assess_component_update` (`ctl/graph_control.rs`) return `Loss`; then `loss_in` has no caller
     (`assess_resource_updates` and `plan_updates` in `lib/src/management/runtime/update_planning.rs`).
   - `ComponentUpdateExecution::plan` (`lib/src/graph/engine/specification.rs`) is an `UpdatePlan`;
     `update_bindings` passes it on. `replaced_state` erases for `Loss::Data` only.
   - `Recreate` becomes "loses the object or more" in `rec/preview.rs`, `ctl/launch.rs`, `ctl/event_loop.rs`
     and `lib/src/management/runtime/driver.rs`; `InPlace` becomes `Loss::None`; `Restart` becomes `restarts`;
     `Reset` becomes `Loss::Data`. The forced plan of the preview is `Loss::Object`.
   - The re-exports in `lib/src/graph.rs` and `lib/src/graph/engine.rs` go. The two resolvers in
     `lib/tests/support/definition.rs` and `lib/tests/reconciliation/resource_dependencies.rs` return `Loss`.
   - The three types stay in `components/contracts`: plugins of the build use them (`components/mock`,
     `components/testing`, `storedproc-common`, `network-common`, the reactions). Leave them.
9. **What the switch makes useless goes.** `Mailbox::kept`, its reader in `gives_up_its_data`, and the
   parameter `keeps` of `Wired::disposed`; the replacement half of `commit_desired` (the new slot, the reset
   record, the entry in `retired_instances`) and of `Prepared::components`; `deferred_update` and the branches
   of `launch_guarded` for a pending recreation. What STAYS: `retired_instances` and its task for removals,
   `ctl/retire.rs`, and `object_gone` for a component that is left without an object. A case of open point 2
   or 3 that keeps the old order may still need `kept` or the new slot: wait for the answer of `main`.
10. **The checks of the order** (`lib/src/test_support/reconciliation/checks.rs`, `enum Rule`). `Step` and
    `ComponentOperation` get words for the staged build, the exchange and the disposal of the old object.
    - `ReplaceRetiresFirst` turns around, with a new name: a replaced component is built beside before it is
      stopped; then stop, exchange, start; its old object is disposed after that start, or at rest.
    - `ProducersBeforeSubscribers` counts the staged build as the creation of a replaced component.
      `SubscribersRemovedFirst` holds for removed components only.
    - `ResourcesBeforeUsers` and `UsersBeforeRelease` stay. For a store that is replaced see open point 3.
11. **Every `allow` of step 5 goes.** A search for `Stage 6, step 6 calls this.` finds nothing. In
    `lib/AGENTS.md`, correct the older words, the retained update, the replacement and the order of a change.
## Decided for you
- Best effort only: "Outside an open change a damaged object is still disposed at the switch" (register, line
  95). A new object that fails after the switch is Failed with its cause; nothing is put back (rule 41).
- The states of a switch: Running, Stopping, Stopped, Starting, Running; for a stopped component none; for a
  failed one Failed, then Stopped or Blocked. Each is in `TRANSITIONS` of `lib/spec/component_state.qnt`, and
  `lib/spec/lifecycle_differences.tsv` stays empty. No Disposing, Pending or Creating.
- "A new object is always built from the accepted configuration" (`choices.md`). A running object that refuses
  new settings is Failed (rule 17); that is not the problem of task 7 (rule 50).
- "The update that a stopped component retains goes" (`plan.md`, stage 6, item 4). For an update that needs a
  new object, task 2 does it (H3). For an update in place see open point 4.
## Not in this step
An open change: the kept object, the put-back, a damaged object that comes back, the stored answer (step 8).
The tests of the flow at a switch (step 12). `Directive::Restart`, `replace`, `begin_again` (step 13). The
Host SDK and `lib-integration-tests` (out of the build) still name the older words: stages 9 and 10.
## Tests
In a new file `lib/tests/management/active_and_staged.rs` beside `drasilib_unit.rs`, through the public API,
on the scripted components, with gates and no sleep. Step 5 has the unit tests of the staged place.
- `u6_the_old_object_runs_until_the_new_one_is_built`: a record passes while the build is at a gate (rule 43).
- `u6_the_switch_stops_the_old_object_and_starts_the_new_one`: hooks in the order build, initialize, stop of
  the old, start of the new, dispose of the old; the states of "Decided for you" (`stateIsOfTheActiveObject`).
- `u6_a_build_that_fails_leaves_the_old_object_running`: Running, records pass, the list has the cause, the
  definition is accepted, no second build by itself (`oldObjectStaysWhenNewCannotBeBuilt`).
- `u6_a_retry_builds_the_new_object_again`: the list is then empty (`requestRetry`).
- `u6_a_new_object_that_does_not_start_is_failed`: nothing is put back (rule 41); the old one is disposed.
- `u6_a_start_during_the_switch_starts_the_new_object` (`theOldObjectIsNotStartedAgain`).
- `u6_a_stop_that_fails_keeps_the_new_object_waiting`: a later stop finishes it (`noStagedObjectIsLeft`).
- `u6_a_newer_definition_replaces_the_staged_object`: only the newest object starts (`discard`).
- `u6_a_damaged_object_is_disposed_at_once_in_best_effort` (`onlyAStagedObjectIsKeptDamaged`, H3).
- `u6_a_stopped_component_is_switched_and_stays_stopped`: no start; the old one is disposed (H3).
- `u6_the_two_objects_never_have_the_store_open_together`: over a whole switch (rule 40).
- `u6_a_shutdown_after_the_switch_disposes_both_objects` (`shutdownLeavesNothingStaged`).
- `u6_an_export_has_no_staged_object`: taken while the build is at a gate (rule 51).
Tests that change: `the_older_words_say_what_the_plan_loses` goes; the other test there uses `UpdatePlan`;
`commit_publishes_one_coherent_revision_and_takes_the_replaced_object_out` changes with task 9. The `g6_...`
tests of `running_changes.rs` stay (`g6_s1_...`: open point 8).
## Open points for main
1. **The commit, and "complete".** The model accepts first. Today one commit holds removals and replacements,
   after the stop of both, and a stop that fails holds it back. No rule says where it goes when only removals
   stop before it. Also: is an accepted update complete (`Command::CompletedUpdates`) when its staged build
   failed? (a) Yes; the failure is a fact of the slot. (b) Only after a retry succeeds.
2. **Other ports, connections or flow settings.** Rule 43 stages every new object. But the runner changes no
   connection of a reader that has run, and refuses a graph side from before a remove and add. Survey 2.4:
   object gone, connections, new object. (a) The old order for these. (b) Build beside, and give the graph
   side at the exchange (a change of the runner or of step 5).
3. **A replaced store.** P6 disposes a component without its store; `ResourcesBeforeUsers` and
   `UsersBeforeRelease` forbid "build beside, then stop" here. No unit model has a replaced part, only an
   absent one. (a) The old order for its users. (b) The new store beside the old one until the switch.
4. **An update in place of a stopped component, and so `held_updates`.** Model: `update` is due in every state
   but Failed, so at once. Contract: `settings_changed` is called "while the component runs". H3 is only about
   an update that needs a new object. (a) Call the hook on the stopped object. (b) Switch to a new object that
   keeps the data. (c) Keep it. With (a) or (b) `held_updates`, `HeldUpdates` and `held_update` go, and
   `u4_the_plan_after_a_retained_update_is_made_from_the_settings_of_the_object` turns around.
5. **`waiting_restarts` is not a retained update.** It restarts a reader whose producer leaves (P5, T3).
   `removing_a_component_a_host_component_reads_leaves_that_input_waiting` and
   `an_authors_removal_leaves_and_a_rename_keeps_the_input_a_host_component_reads` assert its `Restart`
   directive. `rec/preview.rs` seems to restart such a reader without it. (a) It stays until step 13. (b) It
   goes now; the two tests drop that assertion.
6. **The new problem.** The model calls it `CannotBuildNew`, "new object cannot be built"; the rules page
   gives no name. Open: the variant's name, and what `holds_back` says for a component that runs.
7. **`ComponentGeneration` at the exchange.** Late observations and handles compare it, and tests read "same
   number" as "same object". No model has it. (a) A new number. (b) The same, and another mark for the object.
8. **The old object's `dispose` after the new one started.** For `Loss::Data` today's intent is Erase, and
   `g6_s1_a_component_that_loses_its_data_begins_again` asserts it. After the switch such a hook could erase
   what the new object wrote outside the graph. No model has this. (a) Erase. (b) Keep. Also not in the
   models: this `dispose` fails (the state is the new object's now); or the store does not open or
   `Runner::built` refuses after the stop (rule 41 suggests Failed; where does the old object go?).
9. **A Failed component with an update in place.** The model builds a new object (`needsNew`). Rule 17 asks
   for a new definition, a replacement or a removal. Is this update that "new definition"?
10. **`UpdatePlan::restarts`** has no word in `unit_change.qnt`. (a) It stays to step 13. (b) It goes now.
Survey against code: the survey still lists `rebuild_stopped_updates`; it is gone (step 4).
