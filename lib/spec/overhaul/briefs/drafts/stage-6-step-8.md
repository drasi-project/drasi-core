# Stage 6, step 8: an open change in the graph

Short names: `ctl/` is `lib/src/graph/engine/controller/`, `rec/` is `ctl/reconcile/`. `[S6: ...]` marks what
step 6 made and this draft could not read. "Rule n" is a rule of `lib/spec/rules/drasilib-as-a-unit.md`.

## What this step is

Example: `orders` -> `big-orders` -> `email`; `big-orders` keeps its data in the store `disk`. An
all-or-nothing change gives `big-orders` a new setting that needs a new object, and adds `audit`, which reads
`big-orders`. The new `big-orders` runs, and then `audit` fails. All must be as before the change. Today
(after step 6) the graph knows best effort only. At a switch the old object is disposed as soon as the new one
has started, so nothing is left to put back. An added component is built and started at once. The design is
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
THIS STEP makes the graph's half: the kept objects, the wait, the notice, the switch back. The next step makes
the driver's half: when a change opens, when it is applied, when it ends, and the revision of a put-back.

## What is there

- `ctl/staged.rs`: `StagedPlace` holds one object and one `FailedBuild`. A `StagedObject` has `object`,
  `update` and `initialized`; there is no word for a kept object, for damage or for a failure. A newer
  `Operations::stage` first disposes what is in the place, so today it would dispose a kept object.
  `Operations::discard` disposes with `Data::Keep`.
- `ctl/instance.rs` `InstanceSlot::damaged`, with `quarantine` and `damage`: a fact of the active object, held
  at the slot. [S6: the switch clears it, with the failure and the retries.]
- `ctl/command.rs` `enum Command` and `ctl/graph_control.rs` `GraphControl`: no command for an open change.
  `Command::ReconcileComponents` takes `previous`, `desired`, `updates`; `rec/execute.rs` carries it out.
- `rec/realize.rs` `realize`: builds each created component at once, or puts it in
  `Operations::pending_creation`. `Operations::advance_additions` (`ctl/additions.rs`) builds from there.
- `lib/src/graph/component/lifecycle.rs` `enum DependencyWait`: eight reasons, none for "waits for its
  change". No Rust file has it under another name.
- `ctl/dependencies.rs`: `binding_dependencies`, `creation_dependencies`, `absent_parts` and `binding_waits`
  say what a component waits for. A producer that is a node of the graph counts as present.
- `lib/src/status.rs` `Problem` and `Problem::of_need`; `lib/src/lib_core/api/state.rs` `graph_will_act`,
  `blocked_will_start`, `problems_at`. A Pending node whose build is queued counts as "the graph will act". A
  reader that waits for a name in the graph does too: wrong for the readers of `audit` while it waits.
- `ctl/completion.rs` `fail_operation`: records each failure; `stop` follows. `ObservedGraph::own_retry_due`
  and `rec/waits.rs` `stop_again` hold the graph's own retries.
- `ctl/event_loop.rs`: a start request for a damaged object becomes `DesiredMutation::ReplaceComponent`.
  `ctl/shutdown.rs` `cleanup` disposes both objects.
- `graph-runner/src/runner.rs` `Runner::built(id, object, keeps_data)` is the exchange, in both directions.
- `components/contracts/src/configuration_change.rs`: `ChangeMode`, and `PutBackReason::Failed { component,
  cause }`. The journal has an open entry and its reversal (`lib/src/management/journal.rs`: `open_change`,
  `open_after`, `reversal`). No code but tests makes one.

## Tasks

1. **The controller knows the open change.** While one is open it has: the changed and the added components,
   the components to remove, the settings from before, whether the change is prepared or applied, and the
   components that had a failure when the apply began. It is the only copy in the graph, and it goes at the
   end, the put-back and the shutdown. Best effort stays.
2. **Prepare.** The new objects of the changed and the added components are built beside. No running component
   stops, starts, changes its settings or changes its state. A component without an object that the change
   changes is built by the graph with its settings from before; it then takes its update as any other. One
   that cannot be built beside because a part is absent is a wait and does not hold the preparation (rule 59).
   The controller can say: all is prepared, or the failure of a build, with its component.
3. **An added component waits for its change.** It has its node at once: Pending, with the wait as its reason
   and its new object in the staged place. The graph does not build or start it. A start or a stop request
   only records whether it is to run. For its readers it is not present: they wait, with it as the cause. At
   the apply the wait ends, its staged object becomes its object through Creating, and it starts. What a host
   reads says "waits", never "needs fixing" (`WaitsForItsChange` is not in `TO_FIX`).
4. **Apply.** Nothing is applied while a build of the graph goes on (`noChangeIsAppliedDuringABuild`). Then
   each changed component goes through [S6: the operation of the switch], or takes its update in place.
5. **The replaced object is kept.** After the exchange it stays in the staged place, stopped and marked as
   kept, with what the switch back needs: its settings, and its damage with the cause. No `stage`, no
   `discard`, no request and no retry disposes or starts it while the change is open. A damaged one is kept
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
   [S6: the disposal of the old object] says, and the change is no longer open. A Blocked component does not
   hold the end (rule 59). Removals are not begun while the change is open: those components keep running.
10. **Requests and shutdown.** A start, a stop and a retry of one component stay valid while the change is
   open. A shutdown disposes both objects of each component, the kept and the waiting ones too.
11. **What a host reads.** The graph is Changing meanwhile (`anOpenChangeNeverRests`). Correct
   `graph_will_act` and `blocked_will_start` for a node that waits for its change and for its readers.
12. **Ready for step 9.** Calls on `GraphControl` to open (prepare), apply, put back and end, each with an
   answer the driver can wait for, and the notice in a form that fills `PutBackReason::Failed`.
13. **The checks and the text.** The reconciliation recorder (`lib/src/test_support/reconciliation/checks.rs`)
   has words for the kept object and the switch back. Correct in `lib/AGENTS.md` what you made untrue.

## Decided for you

- "Outside an open change a damaged object is still disposed at the switch", and "a damaged object that came
  back is replaced by a start request" (register, Part 3, notes on line 95). The rest: `choices.md`, 52.
- "The second place of a node is a type of its own": no second `Instance`.
- An accepted update is complete when the exchange is done, and the generation gets a new number at each
  exchange. A switch back is an exchange.
- A failed `dispose` of an old object changes no state: `CleanUpFailed`, with a retry.
- Only a component that leaves gets `StateIntent::Erase`.
- An item that only the next step calls may carry one narrow `allow` that names that step.

## Not in this step

- The driver: `ChangeMode::AllOrNothing` on a request, the time limit, `withdraw`, the put-back as a revision,
  a new process that finds an open change, the refusal of other definitions, removals last: step 9.
- The words of the host API and the `u5_` tests: step 10. Data in flow at a switch back: step 12.
- The retained update of a stopped component (6b), and building beside when ports change (6c).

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
- `u6_a_switch_back_starts_the_same_object`: no build, the same object number, a new generation (54).
- `u6_a_put_back_before_the_exchange_starts_the_old_object_again`: the put-back comes during `stop` (55).
- `u6_an_update_in_place_is_put_back_in_place`: the same object, the earlier settings (`putBack`).
- `u6_a_damaged_object_is_kept_in_an_open_change`: rule 60, `onlyAStagedObjectIsKeptDamaged`.
- `u6_a_damaged_object_comes_back_failed`: no `start`; a start request builds a new one (60).
- `u6_an_object_that_had_failed_comes_back_without_its_failure`: `nodeAfterSwitch`.
- `u6_a_failure_with_the_new_settings_is_told_once_before_a_retry`: rule 55, `failsTheChange`.
- `u6_an_earlier_failure_is_not_told`: `anEarlierFailureDoesNotFailTheChange`.
- `u6_a_stop_that_keeps_failing_is_told`: rule 55, `witnessNoPutBackForAStop`.
- `u6_a_switch_back_follows_the_answer_about_the_data`: keeps it, or begins again (61; UF2).
- `u6_a_removal_does_not_begin_while_the_change_is_open`: rule 34, `removalsAreLast`.
- `u6_a_shutdown_of_an_open_change_disposes_every_object`: `shutdownLeavesNothingStaged`.

## Open points for main

1. **An object that cannot be built beside** (its resource is replaced, or before 6c its ports change). Step 6
   disposes the old object first (P6; `choices.md` 52). Rule 54 keeps it. `plan.md` lists the replaced store
   as undecided, "step 8". Choices: refuse such an all-or-nothing change; or dispose, and at a put-back build
   a new object from the earlier settings. If ports are to be left to 6c, 6c must come before this step.
2. **Stopped or Blocked to Failed.** `unit_change.qnt` has it for a damaged object that comes back
   (`everyChangeOfAStateIsInTheTable`). `TRANSITIONS` of `component_state.qnt`, `lifecycle/model.rs` and
   `lib/spec/conformance.py` do not. The survey says that `conformance.py` must learn it; `lib/spec/AGENTS.md`
   (Integrity) forbids changing how it judges. Choices: the owner allows this one addition, read from
   `unit_change.qnt`; or the state model gets it, against the register (note on line 95).
3. **A changed component that is CreationFailed before the change.** `drasilib_unit.qnt` (`beginApply`) builds
   it again with the new settings, and a failure puts the change back. `unit_change.qnt` leaves it in
   `failedBefore` and the change ends as applied. Which one is right?
4. **An update in place that the object refuses, in an open change.** Both models put the change back and
   leave the component as it is. Today's code makes it Failed and never starts that object again
   (`fail_operation`), and the contract's text on `settings_changed` does not say if the object is still
   usable. Choices: it goes on (models); or it is Failed and gets a new object.
5. **The words for a host**: `call-sites.md` has no word for this wait, nor for a reader of `audit`.
6. **`replace` and `begin_again` in an all-or-nothing change, and another kind under one name**: the plan
   gives the second to step 9. No answer is needed here if the driver refuses both until then.
7. **Survey against the code of today**: it lacks the staged place and the stored form; both are there now.
