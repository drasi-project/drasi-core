# Stage 6, step 6: the switch

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vc/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tf`.
Your name for messages and labels is `s6-6`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `s7-10` works in `graph-runner/` and in the scripted store (`components/scripted/src/state_store.rs`).
  Do not edit them; if the runner lacks a call that you need, stop and tell `main` with the signature.
- Another engineer works in `graph-flow/`. You change nothing there.
- Nobody else writes in `lib/` now. Stage 6, steps 4 and 5 are IN your copy.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.
Short names: `ctl/` is `lib/src/graph/engine/controller/`, `rec/` is `ctl/reconcile/`. [S5] marks what step 5
made. It IS in your copy: read `ctl/staged.rs`, `ctl/build.rs` and `ctl/tests/staged.rs` first.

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

**What step 5 made, from its report (check each in your copy):**
- `Operations::stage(&mut self, &Graph, index: usize, ComponentUpdateExecution) ->
  GraphResult<oneshot::Receiver<GraphResult<()>>>`: the staged build (`Operation::Stage`: build and
  initialize). It works in any state of the active object and makes no publication. A build that fails is
  kept at the slot (`staged.failed_build()`: the update and the failure), and `stage` refuses the same update
  until `InstanceSlot::clear_failed_build(&self)`.
- `Operations::discard(&mut self, &Graph, index: usize, DisposeReason) -> oneshot::Receiver<GraphResult<()>>`.
- `InstanceSlot::take_staged(self: &Arc<Self>, update: &str) -> GraphResult<Option<NodeObject>>`. Put the
  object in the active place before the next await.
- `component_type::open_store(&ComponentStore, graph_id: &str, &ComponentSpecification,
  &BTreeMap<ResourceId, ResourceHandle>) -> Result<(), ComponentCreationError>` (async).
- A newer staged build cuts the older one, and begins only after the `dispose` of that object. If that
  `dispose` fails, the object stays and the newer build is refused. A shutdown disposes both objects. A
  component that leaves disposes the active object with Erase, then the staged one with Preserve, and
  `commit_desired` refuses while a leaving component still has a staged object.
- A staged build uses the resources, the component types and the graph side of the moment of its launch.
  `check_descriptor` is not run on it: run for a staged object what a first build runs. The reconciliation
  recorder does not record Stage or Discard yet (task 10).
- Three `allow`s in `staged.rs` wait for you (task 11): on `Operations::stage`, `InstanceSlot::take_staged`
  and `InstanceSlot::clear_failed_build`.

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
   `DisposeReason::Replacement` and `StateIntent::Preserve`: after the new object started, or when the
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
8. **The older words stay in this step.** `ComponentUpdatePlan`, `older_words` and `loss_in` leave `drasi-lib` in
   the NEXT step, with the update that a stopped component retains (`held_updates`). Code that you write
   reads `UpdatePlan` and `Loss`; code that you do not touch keeps the older words.
9. **What the switch makes useless goes.** `Mailbox::kept`, its reader in `gives_up_its_data`, and the
   parameter `keeps` of `Wired::disposed`; the replacement half of `commit_desired` (the new slot, the reset
   record, the entry in `retired_instances`) and of `Prepared::components`; `deferred_update` and the branches
   of `launch_guarded` for a pending recreation. What STAYS: `retired_instances` and its task for removals,
   `ctl/retire.rs`, and `object_gone` for a component that is left without an object. The replacement half goes for
   EVERY case: see "Decided for you", the one path for an object that cannot be built beside.
10. **The checks of the order** (`lib/src/test_support/reconciliation/checks.rs`, `enum Rule`). `Step` and
    `ComponentOperation` get words for the staged build, the exchange and the disposal of the old object.
    - `ReplaceRetiresFirst` turns around, with a new name: a replaced component is built beside before it is
      stopped; then stop, exchange, start; its old object is disposed after that start, or at rest.
    - `ProducersBeforeSubscribers` counts the staged build as the creation of a replaced component.
      `SubscribersRemovedFirst` holds for removed components only.
    - `ResourcesBeforeUsers` and `UsersBeforeRelease` stay as they are.
11. **Every `allow` of step 5 goes.** A search for `Stage 6, step 6 calls this.` finds nothing. In
    `lib/AGENTS.md`, correct the replacement, the order of a change, the erasure and what else you made untrue.

## Decided for you

- Best effort only: "Outside an open change a damaged object is still disposed at the switch" (register, line
  95). A new object that fails after the switch is Failed with its cause; nothing is put back (rule 41).
- The states of a switch: Running, Stopping, Stopped, Starting, Running; for a stopped component none; for a
  failed one Failed, then Stopped or Blocked. Each is in `TRANSITIONS` of `lib/spec/component_state.qnt`, and
  `lib/spec/lifecycle_differences.tsv` stays empty. No Disposing, Pending or Creating.
- "A new object is always built from the accepted configuration" (`choices.md`). A running object that refuses
  new settings is Failed (rule 17); that is not the problem of task 7 (rule 50).
- "The update that a stopped component retains goes" (`plan.md`, stage 6, item 4). For an update that needs a
  new object, task 2 does it (H3). An update in place of a stopped component is the next step: after
  this step only that one is retained (`held_updates`, `HeldUpdates`, `held_update` stay for it).
- **The commit, and when an update is complete.** The commit of the graph (`commit_desired`) stays where it
  is. Removed components are stopped before it, as today. A component that gets its new object beside is NOT
  stopped before it: its staged build and its switch come after the commit. An accepted update is complete
  (`Command::CompletedUpdates`) when the exchange is done: the new object is the active one, and the data is
  kept or lost as the plan says. A staged build that failed leaves the update not complete in the
  configuration store, and failed at the slot. The request that brought it still ends (best effort: applied,
  with a problem in the list), `settled(revision)` returns, and the graph is Settled. A new process then
  builds the component from the accepted configuration and carries out what the plan loses, as it does today
  for an update of a component that is not built.
- **One path for a new object that cannot be built beside.** Two cases: the change also changes the flow side
  of the component (`update_plan::ports_change`: other ports, connections, transforms, a schema, the way to
  start, the size of a buffer of its sender), because the runner gives a graph side for one place and changes
  no connection of a reader that has run; or a resource of the component leaves or is replaced under its own
  name (P6). There the component is stopped and disposed first, then the flow side or the resource changes,
  then it is built as every component without an object is built (the same slot, `Operation::Create`: the
  path of P6 and of a creation that failed), and started if it is to run. No second slot, no entry in
  `retired_instances`: task 9 holds for every case. The states are in the model's table (a node is built
  anew from Disposing). Name in the report each case that takes this path: a later step builds beside there
  too, when the runner can change the plan of a component in place.
- **The erasure.** `dispose` with `StateIntent::Erase` is only for a component that LEAVES the graph (P10,
  LG3: only a removal erases). An object that is replaced is always disposed with
  `DisposeReason::Replacement` and `StateIntent::Preserve`, on both paths: at that moment the data is the new
  object's, or the graph's to empty. When the plan loses the data, the graph empties what it keeps for the
  component (its state, its indexes, its place in the flow: `keeps_data == false`) at the exchange, before
  the new object starts, and the new object starts by its way of starting (G6, B6). So `replaced_state`
  (`graph::engine`) has no user and goes, and `g6_s1_a_component_that_loses_its_data_begins_again` asserts:
  the old object got `Preserve`, and the new one started with nothing. Say in the report every other test
  whose assertion about `Erase` changed.
- **A `dispose` of the old object that fails** changes no state of the component (rule 39). The old object
  stays in the second place, and the graph tries again as it does for every failed `dispose` (its own
  retries, with the limit). The list has the component with `Problem::CleanUpFailed` and `Fix::Retry`,
  holding back nothing, and `retry_component` calls the `dispose` again. No staged build begins meanwhile.
- **A failure after the stop of the old object** (the store does not open, or `Runner::built` refuses): the
  two places are exchanged first, so the failure is the new object's. The component is Failed with the cause
  (rule 41) and is tried again as a start that failed is. The old object is disposed by the rule of task 4.
- **The new problem** is `Problem::UpdateNotBuilt { failure }`, beside `UpdateRefused`: "The object that its
  new settings need could not be built. It goes on as it was, with its earlier settings, and the graph does
  not try again." Its fix is `Fix::Retry`, and it holds back nothing: a component that runs is in no
  `holds_back` (P13). `ComponentInfo::needs_fixing` and the module text of `status.rs` say that a started
  component has no entry but this one and the one of a failed `dispose` of an old object.
- **`ComponentGeneration`** gets a new number at each exchange, and on the path that disposes first. Every
  fence that exists (late observations, queued starts, handles) then treats the old object as replaced, as
  today. Add no second mark.
- **A Failed component whose settings change** gets a new object (the model's `needsNew`), exchanged at rest
  (task 2). That update is the "new definition" of rule 17, and the planner says so already (the object is
  lost at least).
- `waiting_restarts` and `UpdatePlan::restarts` stay as they are (step 13).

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
- `u6_a_dispose_of_the_old_object_that_fails_leaves_the_new_one_running`: the list names it; a retry ends it.
- `u6_a_change_of_the_inputs_disposes_first_and_builds_again`: the one path without a staged object; its
  states, and no second slot.
- `u6_an_update_is_complete_only_after_the_exchange`: a unit test in the crate: after a staged build that
  failed, `CommittedConfiguration::pending_updates` still has the update, and the graph is Settled.
Tests that change:
`commit_publishes_one_coherent_revision_and_takes_the_replaced_object_out` changes with task 9. The `g6_...`
tests of `running_changes.rs` stay; `g6_s1_...` changes one assertion (see "Decided for you", the erasure).

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-6-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-6/`. While you work use `cargo check --locked -p drasi-lib -p drasi-test-graph --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the crate refuses it (`lib/src/lib.rs` has no `allow` line). Never bring that line back, and
  add no `allow`: delete what loses its last user.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -p drasi-test-graph -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

What you built for each task, in one line each. Each case that takes the path without a staged object. Each rule of `checks::Rule` that changed, with its old and new name. Each test whose assertion changed, with why. What the next step (the older words leave; an update in place of a stopped component) and step 8 (an open change keeps the old object and can put it back) must know. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 240 minutes.
