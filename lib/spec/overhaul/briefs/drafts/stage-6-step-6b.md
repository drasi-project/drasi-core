# Stage 6, step 6b: the older words leave, and a stopped component takes its update at once
Short names: `ctl/` is `lib/src/graph/engine/controller/`, `rec/` is `ctl/reconcile/`, `rt/` is
`lib/src/management/runtime/`. "In place": the object gets the new settings through `settings_changed`.
## What this step is
Example: `orders` -> `big-orders` -> `email`; `big-orders` keeps its data in the store `disk`. A person has
stopped `big-orders`. A definition changes its setting `liveSetting`. Its type says: nothing is lost.

**Today.** `Operation::Reconfigure` calls nothing on the object and keeps the update on the component. The
update counts as complete. The object gets the settings at the next start, after the hook `start`. So a
refusal is found only then, and a later plan is made from the settings of the object. The controller also
reads each plan in older words, such as `InPlace` and `Recreate`, which one function makes from `Loss`.

**The design.** Read these first.
- `lib/spec/unit_change.qnt`: `updateDue` needs `live` (no shutdown, in the configuration, with an object, not
  leaving) and `onSameObject` (the plan is in place, the state is not Failed). The action `update` changes no
  state of a component. `needsNew`: an update in place of a Failed component needs a new object.
- `lib/spec/drasilib_unit.qnt`, action `update`: an object that refuses is Failed with the failure `Update`,
  the update is not due any more, and `toRun` stays. Properties `failedUpdateIsAnError` and
  `aLaterDefinitionReplacesTheFailedObject` (U4).
- `lib/spec/unit_flow.qnt`, UF4: an update on the same object changes nothing in the flow.
- `lib/spec/rules/drasilib-as-a-unit.md`: 17 (a refusal is an error of the component), 43 (a staged object is
  for an update that needs a new object), 50 (last sentence), 61 (the component is asked what is lost).

**This step** makes one form of a plan (`UpdatePlan` with `contract::Loss`) and one moment for an update in
place: now. Step 6c builds beside when ports change; step 8 makes the open change.
## What is there
The older words (types in `components/contracts/src/component/update.rs`):
- `lib/src/graph/engine/update_plan.rs`: `older_words`, `loss_in`; `plan_by_loss` returns the older plan. One
  test.
- Re-exports: `lib/src/graph.rs` (the three types, public; the two functions) and `lib/src/graph/engine.rs`.
- `ComponentUpdateExecution::plan` (`lib/src/graph/engine/specification.rs`), and the public
  `ManagementResourceResolver::plan_update` (`lib/src/management.rs`).
- `ctl/graph_control.rs` `assess_component_update`; `ctl/switch.rs` `switch_to`; `rec/execute.rs`
  `loses_data`; `ctl/event_loop.rs` (`Command::CompletedUpdates`, `held_update`); `ctl/launch.rs`
  (`Reconfigure`, and twice in `Start`); the import in `ctl/reconcile.rs`.
- `rec/preview.rs`, four places: a forced replacement, a forced change (`plan.mode = Recreate`), the choice
  between `updating`, `restart` and `forced`, and a replacement built beside with the same settings.
- `rt/update_planning.rs`: `update_bindings`, `assess_resource_updates` (twice), `plan_updates`.
  `rt/driver.rs`: the set `activation`.
- Tests: `ctl/tests/staged.rs`; the resolvers in `lib/tests/support/definition.rs` and
  `lib/tests/reconciliation/resource_dependencies.rs`.

The retained update:
- `ctl/launch.rs`, `Reconfigure`: for an initialized object that is not started, `InPlace` returns at once
  with `require_confirmation = false`. `Restart` calls `apply_component_update` there, so the way that this
  step needs exists. `Start` resolves and applies `pending_update` after the hook `start`.
- `held_update` and `Command::HeldUpdates` (`ctl/event_loop.rs`, `ctl/command.rs`), a branch of
  `CompletedUpdates` and one of `ConfirmUpdates`; `GraphControl::held_updates`; in `rec/commit.rs`
  `commit_desired`, `update.current` is taken from the retained update.
- `rt/update_planning.rs`: `enum HeldUpdates` and the parameter `held` of `plan_updates`; its callers in
  `rt/driver.rs` and `rt/apply.rs` (`preview`, `preview_during_a_change`, `previewed`).
- `SettingsOfWork::left` (`ctl/data_flow.rs`): the work ended before the object took the settings.
  `Operation::Process` then puts the update on the component; so does `give_settings` (`rec/realize.rs`).

What the planner does with each state (`Basis::plan_updates`; read, not run):
- `blocked` is "realization is not `Created`, or `update_failed()`". It raises the loss to the object. A
  component built while a producer was absent has `RealizationState::Blocked`: it gets a new object. One
  stopped because its producer left has `Created` and `waiting_for`: it is updated in place. Both are Blocked
  for a host.
- A component that failed in its start or its work has `Created` and `ComponentLifecycle::Failed`, so it is
  not `blocked`. With nothing lost, the last check of the function refuses the whole definition ("can take its
  new settings only while it runs or is stopped"). Also for Starting, Quiescing, Stopping.
## Tasks
1. **One form of a plan.** `ComponentUpdateExecution::plan` is an `UpdatePlan`. `plan_by_loss`,
   `assess_component_update` and `plan_update` return `Loss` (`plan_update`: open point 3). `older_words`,
   `loss_in`, their test and the re-exports go; a search in `lib/src` and `lib/tests` finds neither them nor
   the three types. `Recreate` is now `loses >= Loss::Object`; `InPlace` or `Restart` is `Loss::None`;
   `Restart` is `restarts`; "not `Preserve`" is `Loss::Data`. A forced replacement loses the object at least,
   and never less than the type says.
2. **An update in place of a component at rest is applied at once.** For a Stopped or a Blocked component,
   `Reconfigure` resolves the settings and calls `settings_changed` once, in the change that brings it. On
   success no other hook is called, no state is published, nothing starts, and the flow does not change (UF4).
   A Blocked component still waits after it. The update does not wait for a producer: `creation_dependencies`
   can put off a `Reconfigure` today. It holds in a stopped instance too (`live`).
3. **Nothing is retained.** All items of "The retained update" that hold or ask for one go: `held_update`,
   `Command::HeldUpdates`, `held_updates`, `enum HeldUpdates` and its parameter, their branches, and the merge
   in `commit_desired`. `Start` applies no update. An update in place is complete when the object has it
   (`applied_update`), as for `restarts` today.
4. **The later plan** is made from the accepted settings (`current`), or from those before an update that the
   graph did not carry out (`unfinished`, which stays).
5. **The state decides between in place and a new object.** Blocked without a failure: in place
   (`onSameObject`). Failed, for any failure: the object is lost at least (`needsNew`), with the exchange of
   step 6. The check that refuses the definition goes: a definition is refused only for a fault of its own,
   its revision or an open change (`aRefusalHasItsCause`, U2). The controller looks at the state again when it
   carries the change out, because a component can fail after the plan.
6. **An update that the work left behind** (`SettingsOfWork::left`). At rest without a failure: task 2 applies
   it. Failed: a new object that keeps the data (`needsNew`). The old object never takes it.
7. **A refusal at rest.** `settings_changed` returns an error, or a setting has no value: the component is
   Failed with the cause (`Problem::UpdateRefused`, `Fix::ChangeDefinition`), no `start` and no `stop` hook is
   called, the accepted configuration stays, the update is complete for the store, and the rest goes on. A
   start request answers with that failure. The states on the way to Failed: open point 1.
8. **A refusal does not make it run.** `toRun` stays: the next definition gives a new object, and a component
   that a person had stopped is Stopped with it. Check the set `activation` in `rt/driver.rs`: for a failed
   component with a new object it reads `lifecycle_requested`, which a stop request sets too (`ctl/stop.rs`
   `begin_stop_reply`). By reading, it would be started.
9. **The text.** In `lib/AGENTS.md`, the rule "Updates are separate from the lifecycle":
   - out: "The controller still reads the plan in older words ... next step of stage 6", and "from the
     settings of the object for an update that a stopped component retains (`held_updates`)";
   - "(a built component that does not run, blocked or failed, loses ...)": only a Failed one;
   - "an in-place update of a stopped component completes with the update retained on the component, applied
     when it next starts": it is applied at once, and is complete then.
   In the rule on component types, "nothing (`settings_changed` on the object that works)" becomes the object
   that it has. Correct each comment in `ctl/`, `rec/` and `rt/` that says "next start" of an update.

**On what `settings_changed` may be called.** The table of hooks (`VALID_CALLS` of `component_state.qnt`) does
not have it: its header says that an update in place leaves the state as it is. So `updateDue` is the rule: a
built object that is not leaving and is not Failed. It never runs beside a step or another hook, so for one
that is Starting, Quiescing or Stopping the graph waits until the hook has returned.
## Decided for you
- "An update in place of a stopped component is applied at once on its object"; "A Failed component whose
  settings change gets a new object (`needsNew`): that update is the "new definition" of rule 17"
  (`choices.md`, step 6b).
- "one function turns the plan into the older words that the controller reads, and it goes with them"
  (`choices.md`, step 4). The three types stay in `components/contracts`: plugins of the build use them.
- "A new object is always built from the accepted configuration", and an unfinished change of a live setting
  is complete when the next program has built the object, "with no `settings_changed`" (`choices.md`).
- "An accepted update is complete when the exchange is done" (`choices.md`, step 6): this stays.
- A component whose new settings need a resource that is absent keeps its old object, and its new one is built
  beside when the resource is there (rules 43, 50, 33; the correction of step 6). Do not send it in place.
- `waiting_restarts` and `UpdatePlan::restarts` stay until step 13 (brief of step 6).
## Not in this step
Building beside when ports change (6c). An open change and its put-back (8, 9). `Directive::Restart`,
`replace`, `begin_again` (13). The path without a staged object: a change of ports, a resource of the old
object that leaves or is replaced (P6), no object, a missing type, another role. The Host SDK,
`components/instance-host` and `lib-integration-tests` (out of the build).
## Tests
In `lib/tests/management/drasilib_unit.rs`, on the scripted components, with gates and no sleep.
- `u3_a_stopped_component_takes_an_update_at_once`: `settings_changed` once, no other hook, still Stopped,
  `pending_updates` empty; the later start gives no settings (`updateDue`).
- `u3_a_blocked_component_takes_an_update_at_once`: both kinds of Blocked; the same object, still Blocked; it
  runs when the producer comes (`onSameObject`).
- `u3_uf4_a_stopped_component_goes_on_where_it_was_after_an_update`: the records that waited pass once (UF4).
- `u3_an_update_reaches_a_component_that_starts_after_its_hook`: `start` is at a gate; the definition is
  accepted; `settings_changed` comes after the hook returned (`aRefusalHasItsCause`).
- `u3_a_failed_component_gets_a_new_object_for_a_live_setting`: failed in its start; the data kept
  (`needsNew`).
- `u3_a_component_that_fails_before_it_takes_its_update_gets_a_new_object`: task 6 (`needsNew`).
- `u4_a_stopped_component_that_refuses_is_failed`: the cause and the fix, no `start`, no `stop`, the others
  run (`failedUpdateIsAnError`).
- `u4_a_stopped_component_that_refused_stays_stopped_after_the_next_definition`: a new object, not started,
  until a start request (`aLaterDefinitionReplacesTheFailedObject`; `toRun`).

Tests that change:
- `u4_the_plan_after_a_retained_update_is_made_from_the_settings_of_the_object` becomes
  `u3_a_later_update_is_planned_from_the_settings_that_the_object_took`: the last question is from 2 to 3, the
  stopped object got 2 and then 3, and the start gives nothing.
- `the_older_words_say_what_the_plan_loses` is deleted with its subject (one line in `deleted-tests.tsv`).
- Only the comments: `u2_a_later_update_is_compared_with_the_form_that_was_used` (`opens.rs`) and
  `host_components.rs`.
## Open points for main
1. **How a component at rest becomes Failed.** `drasilib_unit.qnt` goes from Stopped to Failed in one step.
   `TRANSITIONS` of `component_state.qnt` has neither (Stopped, Failed) nor (Blocked, Failed);
   `unit_change.qnt` leaves this refusal out. Today `fail_operation` publishes Starting, Stopping, Failed for
   a stopped one, though nobody asked for a start. For a Blocked one, (Blocked, Starting) is not in the table;
   with `RealizationState::Blocked` the completion publishes CreationFailed, also not in it. (a) Keep that
   way; a Blocked one passes Stopped first, though its producer is absent. (b) The owner adds both.
2. **The contract is outside `lib/`.** `choices.md` says that its text is corrected. In the frozen tree
   `Component::settings_changed` (`components/contracts/src/contract/component.rs`) and its default error
   still say "while" it runs, and `change_settings` of the kit (`contract/testing.rs`) gives a component that
   is not started a new object. This step corrects (a) text and kit, (b) the text only, (c) neither.
3. **`plan_update` is public.** plan.md says only that the older words leave `drasi-lib`. (a) It returns
   `Loss`; the Host SDK, out of the build, follows in stage 9. (b) It returns `UpdatePlan`. (c) It stays until
   stage 9.
4. **Stopping, with a `stop` that failed.** `updateDue` holds there. No text that I read says if the hook may
   be called on such an object. (a) At once, as the model has it. (b) When a later `stop` has returned.
5. **Where sources and code disagree.** `choices.md` says of a Failed component "the planner says so already".
   It does so only after a refused update, or when the type answers "the object" or "the data"; task 5 follows
   the model. The survey lists `rebuild_stopped_updates` and `LiveAnswer`, which are gone, and
   `applied_update` as a part of the retained update; it stays for the confirmation.
