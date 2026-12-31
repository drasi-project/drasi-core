# Stage 6, step 8: an open change in the graph

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vf/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=5 NEXTEST_TEST_THREADS=5` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`.
Your name for messages and labels is `s6-8`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer works in `lib/src/lib_core/`, `lib/src/config/` and `lib/tests/management/` (the words of a
  host for a change, step 10). You change nothing in `lib/src/lib_core/` and `lib/src/config/`. In
  `lib/tests/management/` you write only your own test files and your `mod` lines in `main.rs`.
- Nobody works in `graph-runner/`, `graph-flow/` and `components/scripted/` now. You change nothing there. If
  your work needs a call of the runner that it does not have, stop that task and tell `main`.
- `lib/src/management/` is the driver's: you change nothing there (step 9b ties the two halves).
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.


Short names: `ctl/` is `lib/src/graph/engine/controller/`, `rec/` is `ctl/reconcile/`. "Rule n" is a rule of
`lib/spec/rules/drasilib-as-a-unit.md`.


## What this step is


Example: `orders` -> `big-orders` -> `email`; `big-orders` keeps its data in the store `disk`. An
all-or-nothing change gives `big-orders` a new setting that needs a new object, and adds `audit`, which reads
`big-orders`. The new `big-orders` runs, and then `audit` fails. All must be as before the change. Today
(after steps 6, 6b and 6c) the graph knows best effort only. At a switch the old object is disposed as soon as
the new one has started, or at once if it is damaged, or if the graph will not start the new one. So nothing
is left to put back. An added component is built and started at once. The design is
rules 41, 53 to 55, 57, 58, 60 and 61, register lines 92, 94, 95 and 96 (with the notes in Part 3 of
`lib/spec/rules/decisions.md`), and these parts of `lib/spec/unit_change.qnt`. Read them all first.
- Prepare: `stage` builds beside for a changed component and for an added one (`stageNewDue`). No switch and
  no update (`mayApply`). An unbuilt component gets its settings from before the change (`builtWith`).
- Apply: `beginApply`, when all is prepared and no build of the graph goes on. It notes `failedBefore`.
  `release` ends the wait of an added component. Then the switches.
- `kept`: the object that a switch replaced stays, stopped, until the change ends; a damaged one too
  (`keptAtSwitch`, `damagedKept`). `discard` does not touch it.
- `noticeDue` and `failsTheChange`: a component fails with the new settings, and the change is put back.
- `putBack`: the settings from before the change return, and a kept object comes back by the same switch
  (`nodeAfterSwitch`, `switchedBackToDamaged`). `endChange`: all is applied, and the kept objects go.
THIS STEP makes the graph's half: the kept objects, the wait, the notice, the switch back. Step 9b makes
the driver's half with the graph: when a change opens, is applied and ends. Step 9a makes what needs the store
only, with the revision of a put-back.


## What is there


- `ctl/staged.rs`: `StagedPlace` holds one object and one `FailedBuild`. A `StagedObject` has `object`,
  `update`, `initialized` and `settings`; without settings it is an old object that was replaced. There is no
  word for a kept object, for damage or for the failure that it had. `Operations::stage` disposes what is in
  the place, but `advance_build` does not call it while `Operations::old_objects` has the component: today a
  newer definition waits until the old object is gone. `Operations::discard` disposes with `Data::Keep`.
- `ctl/instance.rs` `InstanceSlot::damaged`, with `quarantine` and `damage`: a fact of the active object, held
  at the slot. The switch clears it: `complete_exchange` (`ctl/switch.rs`) reads the damage only for
  `OldObject::at_once` (dispose at once). Then `InstanceSlot::has_another_object` empties `damaged`, and
  the published failure becomes none and the count of retries zero. Nothing keeps the damage, its cause or
  the failure for the old object.
- `ctl/command.rs` `enum Command` and `ctl/graph_control.rs` `GraphControl`: no command for an open change.
  `Command::ReconcileComponents` takes `previous`, `desired`, `bindings`, `activation`,
  `delete_owned_resources` and `updates`. `rec/execute.rs` disposes what leaves, then commits. The switches
  come after the commit, in the loop of the controller, and its answer waits for them (`answer_changes`).
  `Command::RetryNewObject` is new.
- `rec/realize.rs` `realize`: builds each created component at once, or puts it in
  `Operations::pending_creation`. `Operations::advance_additions` (`ctl/additions.rs`) builds from there.
- `lib/src/graph/component/lifecycle.rs` `enum DependencyWait`: eight reasons, none for "waits for its
  change". No Rust file has it under another name.
- `ctl/dependencies.rs`: `binding_dependencies`, `creation_dependencies`, `absent_parts` and `binding_waits`
  say what a component waits for; `absent_for_build` says what a new object waits for, also a staged one. A
  producer that is a node of the graph counts as present, unless its own connections failed.
- `lib/src/status.rs` `Problem` and `Problem::of_need`, with the new `UpdateWaits` and `UpdateNotBuilt`;
  `lib/src/lib_core/api/state.rs` `is_changing`, `graph_will_act`, `blocked_will_start`, `problems_at`. A
  component is Changing while `NewObject::under_way` is true, also while an old object waits for its
  `dispose`. A Pending node whose build is queued counts as "the graph will act". A reader that waits for a
  name in the graph does too: wrong for the readers of `audit` while it waits.
- `ctl/completion.rs` `fail_operation`: records each failure; `stop` follows, but not at rest
  (`publish_way_to_failed_at_rest`). `ObservedGraph::own_retry_due` and `rec/waits.rs` `stop_again` hold the
  graph's own retries. Those of the `dispose` of an old object are in `advance_old_objects` (`ctl/switch.rs`).
- `ctl/event_loop.rs`: a start request for a damaged object becomes `DesiredMutation::ReplaceComponent`, and
  the new object is built beside by the switch. While a component switches, the request goes to
  `retry_new_object` first. `ctl/shutdown.rs` `cleanup` disposes both objects.
- `graph-runner/src/runner.rs`: `Runner::built(id, object, keeps_data)` is the exchange, in both directions,
  when the plan and the inputs stay. With another plan or other inputs it is `prepares` and `built_with`,
  which always begins again. Each exchange gives the object a new `ObjectNumber`. A damaged object
  (`Returned::Damaged`) is not for either call. DrasiLib makes no exchange back today.
- `components/contracts/src/configuration_change.rs`: `ChangeMode`, and `PutBackReason::Failed { component,
  cause }`. The journal has an open entry and its reversal (`lib/src/management/journal.rs`: `open_change`,
  `open_after`, `reversal`). No code but tests makes one.

*What steps 6, 6b and 6c made (read it before the tasks).*
- The switch, `ctl/switch.rs`: `switch_to` makes one `Switch` for each changed component, with its `Build`
  (`Due`, `GoesOn`, `Ready`, `Failed`) and its `Stops` (`Drains`, `IsCut`). `advance_switches` moves them at
  each pass. When the build is `Ready` the stop begins at once: nothing waits for the other components.
- `OldObject` is the controller's note on a replaced object that waits for its `dispose`; its `place` is the
  plan and the inputs that it had. `NewObject` is what a host reads of the two objects.
- The slot owns both places: the active one, and the `StagedPlace` (`ctl/staged.rs`). After
  `InstanceSlot::exchange` the old object is in the staged place, without its settings.
- Another plan: `DataFlow::new_place` gives a `NewPlace`, checked by `Runner::prepares`, which reserves
  nothing. `Runner::built_with` exchanges the object, the plan and the inputs. `Exchanged` gives back the
  number of the old object, the old plan and the old inputs; `OldObject::place` keeps the last two.
- The stores: `take_place` (`ctl/launch.rs`) closes the old store after `stop` has returned, and empties it if
  the data is lost. Then it opens the store of the new place, or the same one again.
- At rest (6b): a Stopped or Blocked component takes an update in place at once (`Operation::Reconfigure`). A
  Failed or damaged one gets a new object by the switch. No update is retained.
- The data: `loses_data` of the update decides at the exchange. `HeldObject` says who has the object. `Leaves`
  says what a disposed one leaves. `Runner::object_gone_data_stays` is only for a component whose old object
  goes before the new one is built. No switch calls it.
- For a switch BACK, not there: a gate between built and switched; the old object's settings, damage and
  failure; an exchange that takes it (`is_ready_for` needs settings, and `Wired::built` and `built_with` do
  nothing for `HeldObject::Back`); a `NewPlace` from an `OldPlace` (`place` is `None` when both objects had
  the same place); a way to open the old store again; its data, if the exchange emptied it.

*What step 9a made (the driver and the store; you do not change it).*
- An all-or-nothing change that is open is a state of the driver (`lib/src/management/runtime/open_change.rs`).
  While it is open the driver gives the graph the configuration from before it
  (`CommittedConfiguration::for_the_graph`), so today nothing of such a change reaches the graph, and it ends
  only in a put-back (the time limit, a withdrawal, a new process).
- `Driver::prepare_and_apply` in that file is empty. It is the one place where step 9b will call what you
  make. It is awaited inside a turn of the driver, so a call of yours that waits for a build there would hold
  back the time limit and the withdrawal: see task 12.

## Tasks


1. **The controller knows the open change.** While one is open it has: the changed and the added components,
   the components and the resources to remove, the settings from before, whether the change is prepared or
   applied, and the components that had a failure when the apply began. It is the only copy in the graph, and
   it goes at the end, the put-back and the shutdown. Best effort stays.
2. **Prepare.** The new objects of the changed and the added components are built beside. No running component
   stops, starts, changes its settings or changes its state. A component without an object that the change
   changes is built by the graph with its settings from before; it then takes its update as any other. One
   whose creation had failed is built at the apply, with the settings of the change. A new object that cannot
   be built because a part is absent holds the change open: it is not applied until the part is there. A built
   component that waits for a producer does not hold it (rule 59). The controller can say: all is prepared, or
   the failure of a build, with its component.
3. **An added component waits for its change.** It has its node at once: Pending, with the wait as its reason
   and its new object in the staged place. The graph does not build or start it. A start or a stop request
   only records whether it is to run. For the running graph it is not present (P11). At
   the apply the wait ends, its staged object becomes its object through Creating, and it starts. What a host
   reads says "waits", never "needs fixing" (`WaitsForItsChange` is not in `TO_FIX`).
4. **Apply.** Nothing is applied while a build of the graph goes on (`noChangeIsAppliedDuringABuild`). Then
   each changed component goes through the switch of `ctl/switch.rs` (`advance_build` builds beside,
   `advance_exchange` stops, `InstanceSlot::exchange` and `take_place` exchange inside the operation `Stop`,
   `complete_exchange` queues the start), or takes its update in place.
   An object that refuses its update is told as a failure (task 6), but it goes on with its earlier settings:
   it is not stopped and not Failed.
5. **The replaced object is kept.** After the exchange it stays in the staged place, stopped and marked as
   kept, with what the switch back needs: its settings, and its damage with the cause. No `stage`, no
   `discard`, no request and no retry disposes or starts it while the change is open. So `is_settled`,
   `OldObject::at_once` and `discard_staged` leave it, and it does not hold back an answer
   (`answer_changes`, `new_object_settles`). A damaged one is kept
   too, and is disposed at the switch only outside an open change.
6. **The notice.** While the change is applied, the first failure of a changed or added component with its new
   settings is told, once, with the component and its failure. It is told before the graph's own retry, also
   for a failure that can pass. A component that lost its place while it was stopped for the switch counts. In
   every phase a `stop` of an old object that has used up its retries is told too. A failure from before the
   apply is not told, until the component has a new object. One of an unchanged component never is.
7. **The put-back.** On one call the graph works toward the settings from before:
   - a component with a kept object switches back to that same object, by the operation of the switch;
   - a component that was not switched keeps its object, and its staged one is disposed. If its `stop` was
     already called, the old object starts again when `stop` has returned;
   - a component that took its settings in place gets the earlier ones, as any update;
   - an added component leaves the graph with its objects and its data. Nothing is removed that was to be.
   The switch back needs no build. The new object is disposed as an old one is after a switch, and at the
   switch back itself when it is damaged. `keeps_data` has the same answer in both directions (rule 61, UF2).
8. **What comes back.** An object that was not damaged comes back at rest with no failure, also when it had
   failed, and starts if it is to run. A damaged one leaves its component Failed with its first cause, and it
   is never started; a start request builds a new object (register, line 95).
9. **The end.** On one call, when no component of the change has a step left, the kept objects are disposed as
   `Operations::advance_old_objects` (`ctl/switch.rs`, by `Operations::discard` with
   `DisposeReason::Replacement`, with the data kept and with
   retries of its own) says, and the change is no longer open. A Blocked component does not
   hold the end (rule 59). Removals are not begun while the change is open: those components keep running,
   and no resource that the change removes is released.
10. **Requests and shutdown.** A start, a stop and a retry of one component stay valid while the change is
   open. A shutdown disposes both objects of each component, the kept and the waiting ones too.
11. **What a host reads.** The graph is Changing meanwhile (`anOpenChangeNeverRests`). Correct
   `graph_will_act` and `blocked_will_start` for a node that waits for its change and for its readers.
12. **Ready for step 9b.** Calls on `GraphControl` to open (prepare), apply, put back and end, each with an
   answer the driver can wait for, and the notice in a form that fills `PutBackReason::Failed`. A call returns
   when the graph has taken it, not when the work is done: "all is prepared", "applied", the failure of a
   build or of a component, and "ended" come as notices that the driver can await beside its time limit and a
   withdrawal. Say in the report where step 9b reads each.
13. **The checks and the text.** The reconciliation recorder (`lib/src/test_support/reconciliation/checks.rs`)
   has words for the kept object and the switch back; `Stage`, `Exchanged` and `Discard { replaced }` are
   there. Correct in `lib/AGENTS.md` what you made untrue.


## Decided for you


- "Outside an open change a damaged object is still disposed at the switch", and "a damaged object that came
  back is replaced by a start request" (register, Part 3, notes on line 95). The rest: `choices.md`, 52.
- "The second place of a node is a type of its own": no second `Instance`.
- An accepted update is complete when the exchange is done, and the generation gets a new number at each
  exchange. A switch back is an exchange.
- A failed `dispose` of an old object changes no state: `CleanUpFailed`, with a retry.
- Only a component that leaves gets `StateIntent::Erase`.
- An item that only step 9b calls may carry one narrow `allow` that names that step.
- `choices.md`, 52, on this step: a staged build that waits for a part holds the change open; a removed
  resource is released last; a creation that had failed is built at the apply; an object that refuses an
  update in place goes on, and the change is put back.
- **Every changed component that has an object gets its new object beside**, also when its ports or its
  connections change: step 6c made that, and it is in your copy.
- **The graph has the settings of the change only from the apply** (rule 58; the owner: "the preparations
  are isolated from the running graph"). While the change is prepared, the configuration of the graph is the
  one from before: what `follow_graph`, the waits, the retries and a build by the graph itself read. Only the
  staged builds get the settings of the change, with the call that opens it. At the apply the configuration
  of the graph becomes that of the change in one step, before the first switch. So today's order in
  `rec/execute.rs` (removals, release of resources and commit before the staged build) is not the order of
  an open change.
- **A node that waits for its change has no place in the data flow** (UF3; P11: "for its subscribers it is
  not in the graph yet"). It gets its place and its connections at the apply, as a new component does at a
  commit today. Its staged object becomes its first object by a way of its own, through Creating:
  `InstanceSlot::exchange` expects an object in the active place and is not that way.
- **A resource that the change removes is released with the removals** (rule 34, P6): last, after the end of
  the open change, with the dispose of the objects that use it. While the change is open those components
  keep their object and go on. A change that would build a resource again under its name while a built
  component uses it is refused by the driver before acceptance (step 9a): nothing for it here.
- **A part that leaves while the change is open** (a resource of the host that is no longer there): every
  object that was built with it is disposed, the kept one too, as `discard_staged` does today (P6;
  `drasilib_unit.qnt`, `partLeaves`). Rule 54 keeps no object whose part is gone. At a put-back that
  component has no object and waits for the part.
- **A changed component whose creation had failed (U5).** At the apply the graph builds it with the settings
  of the change, as after any definition (`drasilib_unit.qnt`, `beginApply`: a new definition is the way out
  of a failed creation, rule 17). From then it has the settings of the change, so its failure is told (rule
  55). In `unit_change.qnt` this is the graph that builds the object by itself (`newlyBuilt`): it takes the
  component out of `failedBefore`. The two models agree: one allows the build, the other says when.
- **An update in place that the object refuses, in an open change.** The refusal is told as the failure
  that puts the change back, and the component goes on with its object and its settings from before: it is
  not stopped and it is not Failed (`drasilib_unit.qnt`, `update`). Outside an open change nothing changes:
  the component is Failed (rule 17). Say in the doc of `settings_changed` of the contract
  (`components/contracts/src/contract/component.rs`, that one doc text only) what the models rely on: an
  object that returns an error has changed nothing and still has its earlier settings. A panic damages the
  object, as always.
- **The data at a switch back follows the answer of the change** (rule 61; `unit_flow.qnt`, UF2 and
  `follow`: every exchange of a component that does not keep its data begins again). The switch back is an
  exchange like the switch: the store of the new object is closed, and emptied when the component answered
  that it loses its data; the store of the old place is opened again; the runner exchanges back to the old
  plan and the old inputs; the component goes on or begins again as it answered. So a component that begins
  again has lost its earlier data at the switch, and the put-back does not bring it back. What the entry of
  the put-back in the configuration store says is the driver's and not yours.
- **A damaged object that comes back** is exchanged in the runner like any other, with the same answer about
  the data. The damage is a fact of the controller only: the component is Failed with its first cause, and
  nothing starts that object.
- **An object that a program supplied** cannot be built again by the graph. In an open change such a
  component takes its update in place or not at all: a change that needs a new object for it fails in the
  preparation, with that cause. Step 11 decides the rest.
- **A logged graph** gets no rule of its own: there `Runner::prepares` refuses another plan, that is a build
  that failed, so the preparation fails and the change is put back with that cause. One test, if a test of
  this crate can build a logged graph today; if none can, say so in the report.
- **The word of the wait.** One new reason of `DependencyWait`: `ItsChange { revision }`, with the revision
  of the open change (the model's `WaitsForItsChange`). Its text for a host: "its change (revision 7) is not
  applied yet". It is never in the list of what needs fixing. No reader needs a word: a reader that is in
  the graph does not have the new input before the apply, and a reader that the change adds waits for its
  change too. The words of the host page are step 10.
- **From Stopped or Blocked to Failed.** A damaged object that comes back at a put-back leaves its component
  Failed (`unit_change.qnt`, `nodeAfterSwitch`). The state table has no direct change from Stopped or Blocked
  to Failed, and the owner has not answered yet whether it gets one. Until then use the ONE function that
  today's code has for a component at rest that becomes Failed, `publish_way_to_failed_at_rest`
  (`ctl/completion.rs`): it publishes the states between without a hook. Add no second way, change no table
  and no tool, and add no line to `lifecycle_differences.tsv`: `python3 lib/spec/conformance.py` must stay
  at "0 not allowed". The owner's answer then changes that one function.
- **`replace`, `begin_again` and another kind under one name** in an all-or-nothing change: the driver
  refuses them before acceptance (step 9a). Nothing for them here.
- The survey (`.overhaul/surveys/stage-6.md`) is older than the code. Where the two differ, the code and
  this brief count.

## Not in this step


- The driver: the time limit, the withdrawal, the put-back as a revision, a new process that finds an open
  change, the refusal of other definitions (9a); prepare, apply, end and removals with the graph (9b). Step 9a
  also refuses `replace`, `begin_again`, another kind under one name, and a resource in use that would be
  built again.
- The words of the host API and the `u5_` tests: step 10. Data in flow at a switch back: step 12b.
- A new object where the old one must go first (`replace` of `rec/preview.rs`): a resource of it leaves or is
  replaced, or it gets another role. Step 9a refuses those in an open change; a removed resource goes last.


## Tests


No host can open such a change before step 10, so these are unit tests that drive the controller, on
`lib/src/test_fixtures/scripted.rs`, in a new file beside `ctl/tests/staged.rs`.
- `u6_nothing_is_switched_while_the_change_is_prepared`: no hook of a running object is called (58).
- `u6_an_unbuilt_component_gets_its_earlier_settings_meanwhile`: rule 58, `builtWith`.
- `u6_nothing_is_applied_during_a_build_of_the_graph`: `noChangeIsAppliedDuringABuild`.
- `u6_an_added_component_waits_for_its_change`: Pending with the reason, built beside, not started; its reader
  waits and nothing needs fixing (57; `aNewNodeWaitsForItsChange`).
- `u6_an_added_component_leaves_at_a_put_back`: `noNodeWaitsForAChangeThatEnded` (57).
- `u6_an_open_change_keeps_the_old_object`: stopped, also after a retry and a stop request (54;
  `theOldObjectIsKeptWhileTheChangeIsOpen`, `theOldObjectIsNotStartedAgain`).
- `u6_a_kept_object_is_disposed_when_the_change_ends`: once, data kept (54; `noStagedObjectIsLeft`).
- `u6_a_switch_back_starts_the_same_object`: no build, the same object in the script, a new generation (54).
- `u6_a_put_back_before_the_exchange_starts_the_old_object_again`: the put-back comes during `stop` (55).
- `u6_an_update_in_place_is_put_back_in_place`: the same object, the earlier settings (`putBack`).
- `u6_a_refused_update_in_place_is_told_and_the_component_goes_on`: Running, not Failed (`choices.md` 52).
- `u6_a_part_that_is_absent_holds_the_change_open`: not prepared until the part is there (33, 59).
- `u6_a_failed_creation_is_built_again_at_the_apply`: with the settings of the change (17, 55).
- `u6_a_removed_resource_stays_until_the_change_ends`: rule 34, P6.
- `u6_a_damaged_object_is_kept_in_an_open_change`: rule 60, `onlyAStagedObjectIsKeptDamaged`.
- `u6_a_damaged_object_comes_back_failed`: no `start`; a start request builds a new one (60).
- `u6_an_object_that_had_failed_comes_back_without_its_failure`: `nodeAfterSwitch`.
- `u6_a_failure_with_the_new_settings_is_told_once_before_a_retry`: rule 55, `failsTheChange`.
- `u6_an_earlier_failure_is_not_told`: `anEarlierFailureDoesNotFailTheChange`.
- `u6_a_stop_that_keeps_failing_is_told`: rule 55, `witnessNoPutBackForAStop`.
- `u6_a_switch_back_follows_the_answer_about_the_data`: keeps it, or begins again (61; UF2).
- `u6_a_removal_does_not_begin_while_the_change_is_open`: rule 34, `removalsAreLast`.
- `u6_a_shutdown_of_an_open_change_disposes_every_object`: `shutdownLeavesNothingStaged`.
- `u6_a_part_that_leaves_disposes_the_kept_object_too`: at the put-back the component is Pending and waits
  for the part (P6, `partLeaves`).
- `u6_the_graph_has_the_settings_of_the_change_only_from_the_apply`: a component without an object is built
  with its settings from before while the change is prepared (rule 58).
- `p11_a_node_that_waits_for_its_change_says_so`: Pending, `DependencyWait::ItsChange`, nothing to fix, no
  place in the data flow (P11, UF3).

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-8-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-8/`. While you work use `cargo check --locked -p drasi-lib --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). An item that only step 9b calls may carry one narrow `allow` that names that step; delete what loses its last user.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib --all-targets -- -D warnings` (and once with `--features otel-context`), `cargo fmt -p drasi-lib -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The new tests 20 times in a row: `cargo nextest run --locked -p drasi-lib -E 'test(/u6_/) | test(/p11_/)' --stress-count 20`.

## Report (final message, at most 30 lines)

What you built for each task, in one line each. The calls of `GraphControl` that step 9b uses (open, apply, put back, end) with their answers, and the form of each notice, in at most twelve lines of code. Each `allow` that names step 9b. What a switch back still cannot do, if anything. For each test of the brief: passes, or what it needs that is not there. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 240 minutes.
