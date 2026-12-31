# Stage 6, step 13: `replace`, `begin_again`, and what a preview says is lost

Short names: `rt/` is `lib/src/management/runtime/`, `ctl/` is `lib/src/graph/engine/controller/`, `rec/` is
`ctl/reconcile/`. "Rule n" is a rule of `lib/spec/rules/drasilib-as-a-unit.md`; G6, B7 and the like are rules
of `lib/spec/rules/computation-graph.md`. "The page" is `lib/spec/overhaul/call-sites.md`.

## What this step is
Example: `orders` -> `big-orders` -> `email`; `big-orders` keeps its data in the store `disk`. **Today** a
host writes `.directive(Directive::Replace(vec!["big-orders".into()]))`. No word throws the data away, and a
preview does not say what is lost.
**The design** (the page, 3.1 and 3.2). `.replace("big-orders")`: "Build a new object for this component. It
keeps its data." `.begin_again("big-orders")`: "This component throws its data away and begins again, and so
do its readers." Both go on any request: `core.update_component("big-orders", |entry|
entry).begin_again("big-orders").await?`. And `core.preview(Request::removal("big-orders")).await?.loses` says
what is lost. Read first:
- Rules 11, 12, 14 (the preview lists the components that a change reaches), 17 (a replacement is a way out of
  a refused update), 35 to 43 and 50 (the switch), 61. G6, B6, B7, A6, P10; S5 and G9 (a lost place).
- `component_state.qnt`, action `requestReplace`: only for a component with an object (`WITH_OBJECT`); it does
  not change `toRun`. `unit_change.qnt`: `needsNew` with `Recreate`, `stage`, `switchStop`, `switched`.
- `unit_flow.qnt`, UF2, action `follow`: at an exchange a component of `KEEPS` changes nothing in the flow,
  and any other one is `begunAgain`. Properties `aComponentThatKeepsItsDataGoesOn`, `aNewObjectBeginsAgain`.
  UF5: a new object that keeps the data keeps the error of a lost place too.
- `graph_flow.qnt` has `restart` and `replace` in its action `request`, but every new object begins again
  there: it has no planned change (its header, G6). So `unit_flow.qnt` is the model for `.replace`.
  `drasilib_unit.qnt` leaves the words out (header).
**This step** makes the two words, one plan for both, and `Preview::loses`.

## What is there
- `components/contracts/src/configuration_change.rs`: `Directive` (`Replace`, `Restart`, by name) and
  `ChangeDirective` (the same two, by ID, stored in the change).
- `lib/src/management/request.rs`: `ChangeRequest::{directive, directives, options}`.
  `lib/src/management/apply.rs`: `ApplyOptions::directives`, and `directive_ids`, which turns names into IDs
  and refuses an unknown one at `directives[i].replace[j]`. `lib/src/lib_core/api.rs` passes them on; a host's
  own change and a request with `provide` refuse them. `Request::replace(definition)`, a full definition, is
  another thing and stays.
- `Basis::plan_updates` (`rt/update_planning.rs`): a named component that also changes, or whose earlier
  update is not complete, gets an `UpdatePlan`; `replace` raises its loss to `Loss::Object`. One with no
  change of its own gets no plan. `journal::accepted_directives` makes an `AcceptedDirective` for it
  (`DirectiveAction::{Replace, Restart, Erase}`), and after the commit `Driver::finish_directives` sends
  `DesiredMutation::ReplaceComponent`.
- `rec/preview.rs` gives such a replacement `Loss::Object`, always. So `begin_again` cannot go that way
  without a change in the controller. A plan can: `Driver::update_bindings` gives each accepted update to the
  controller with its loss, also with equal settings, and `Operations::switch_to` (`ctl/switch.rs`) takes
  `keeps_data` from the loss. `journal::change_between` writes an `Updated` operation with equal images for
  it. The readers need no plan: they follow in the flow (B7).
- `restart` has a second user, inside the library: `Basis::waiting_restarts` (`rt/apply.rs`) adds
  `ChangeDirective::Restart` for a running reader that the request makes wait, such as `email` when
  `big-orders` is removed (P5). `UpdatePlan::restarts` is its part of a plan.
- Isolated components get the words by ID: `rt/isolated.rs`, and `applicable_directives` in `isolation.rs`.
  Others that match on the variants: `journal.rs` (`check_directives`, `accepted_updates`), `rt/basis.rs`
  (`touched_by`), `rt/apply.rs` (`prepare_definition`).
- `Preview` (`request.rs`) has `change`, `findings`, `normal_form`. `Basis::previewed` (`rt/apply.rs`) makes
  it with the same `plan_updates` as a commit. `PlannedLoss` does not exist. `begin_again` is only in the
  author's kit (`contract/testing.rs`).
- Tests with the older words: in `lib/tests/management/`, `running_changes.rs` (three),
  `active_and_staged.rs`, `reconciliation_order.rs` (cases "replace" and "restart"), `apply_definition.rs`
  (three), `host_components.rs` (one; two more read the `Restart` of `waiting_restarts`), `drasilib_unit.rs`.
  Also `configuration_change/tests.rs` of the contracts, `journal/tests.rs`, `rt/tests/journal.rs`.

## Tasks
1. **The two words.** `ChangeRequest::replace(name)` and `begin_again(name)`, on an apply, a shortcut and a
   preview, each as often as needed. `ApplyOptions` has both as lists of names. The words are a part of the
   request: the same request ID with another word is a `RequestConflict` (rule 11).
2. **The older words go, with no alias**: `Directive`, `.directive(..)`, `.directives(..)`,
   `ApplyOptions::directives`. A name that is no component of the configuration that the request produces is
   refused before anything is stored, as today (open point 7).
3. **The stored change says the word by ID.** `ChangeDirective` gets "begin again";
   `components/contracts/schemas/configuration-change.schema.json` follows (`DRASI_UPDATE_SCHEMAS=1`). An
   isolated component gets the word in its share.
4. **One plan for both words.** A named component that has an object gets a plan in the committed change, also
   when nothing of its own changes: `replace` loses the object at least, `begin_again` the data. With equal
   settings its type is not asked. An earlier plan that is not complete is replaced, and what it lost is lost
   still. `finish_directives` makes no new object for a word any more.
5. **After `replace`**: the new object is built beside, the component switches and goes on at the same record
   with the same numbers, and its readers keep their place. If the new object cannot be built, the old one
   stays (rule 50).
6. **After `begin_again`**: the same switch, and the data is gone at the exchange. The new object starts by
   its way of starting, its output has a new epoch, and every reader after it begins again on its own object.
   No `dispose` gets `Data::Erase`.
7. **A word makes nothing run.** A Stopped component stays Stopped with its new object, a Blocked one Blocked.
   A Failed one that is to run runs again. In a stopped instance nothing starts.
8. **`Preview::loses`** is a `Vec<PlannedLoss>` with `component` (its name) and `loss: Loss`, made from the
   plans of the preview and from no second judgement. A removed component loses its data. When a component
   begins again, every reader after it is listed with `Loss::Data`, whatever its own plan says (rule 14, B7).
   A bootstrap provider is no sender (K2), so it brings no reader in.
9. **`restart` as a word of a request goes**, with the arms of `finish_directives` that only a request could
   reach. `waiting_restarts` stays (open point 1).
10. **The text**: the comments; in `lib/AGENTS.md`, the rules "Updates are separate from the lifecycle" and
    "The configuration change" where they name directives.
11. **The four tests that step 6b left open**: the end of "Tests".
This step calls, and does not change, these items of the controller: `GraphControl::reconcile_components` with
its `updates`, `ComponentUpdateExecution`, `GraphControl::completed_updates`. Another engineer writes in
`ctl/`. If a word needs a change there, report it.

## Decided for you
- The page: "The last two are words on any request, also on one that changes nothing else";
  `.options(options)` is "The same choices as one value"; "Preview gets `loses: Vec<PlannedLoss>`, with
  `component`, `loss: Loss` and what is thrown away".
- "Only a component that leaves the graph gets `dispose` with Erase"; "A later plan loses at least what the
  plan that it replaces lost and did not carry out"; "An accepted update is complete when the exchange is
  done" (`choices.md`).
- "The words `replace` and "begin again" inside an all-or-nothing change are refused until step 9 decides
  them" (`choices.md`). No host can ask for such a change before step 10, so build nothing for it.
- `replace` of a component without an object is accepted and does nothing, as today (`requestReplace`; rule
  8). Send no plan for a creation that failed for good: `rec/preview.rs` then refuses the whole change.

## Not in this step
An open change (8, 9). The words of step 10. An object of the program (11). A logged graph. Changed ports
(6c).

## Tests
In `lib/tests/management/drasilib_unit.rs`, with gates and no sleep. `Keep::Count` shows the data.
- `g6_replace_gives_a_new_object_that_goes_on`: only the word; the count goes on, `email` gets no hook call,
  and the type, which would answer "the data", is not asked (`aComponentThatKeepsItsDataGoesOn`).
- `b7_begin_again_empties_the_component_and_its_readers`: only the word; the count begins at 1, `email` begins
  again on its object, `dispose` has `Data::Keep` (B6, P10, `aNewObjectBeginsAgain`).
- `u3_begin_again_with_a_live_setting_loses_the_data`: the type says "nothing", and the word counts (G6).
- `u3_a_word_does_not_start_a_component_at_rest`: both words, Stopped and in a stopped instance (`toRun`).
- `u4_replace_is_the_way_out_of_a_refused_update`: the data stays and the component runs (rule 17).
- `g9_replace_keeps_the_error_of_a_lost_place_and_begin_again_ends_it`: UF5.
- `u4_a_word_replaces_a_plan_that_is_not_complete`: `u4_a_directive_...` with the two words (U4).
- `u2_the_same_request_id_with_another_word_is_a_conflict`: rule 11.
- `u3_a_preview_says_what_is_lost`: a kept setting, each word, a removal; the readers of the one that begins
  again; nothing is stored, and the apply that follows has the same losses (rules 12 and 14).
Tests that change: in `replace_builds_a_component_again_once`, `operations` has the update with equal images
and its plan. Deleted, with a line in `deleted-tests.tsv`: `restart_runs_once_and_its_completion_is_recorded`,
`request_directives_name_components`; the case "restart" goes too.
The four of step 6b, all with `loses(Ok(Loss::None))`. One that fails is kept with `#[ignore = "<the rule and
the cause>"]`:
- `u3_a_component_at_rest_takes_an_update_in_a_stopped_instance`: `settings_changed` once and no other hook;
  `core.start()` starts the same object (`canUpdate` of `drasilib_unit.qnt`: `live` is "not shut down").
- `u3_a_component_whose_stop_failed_takes_an_update`: `stop` fails for good, `big-orders` is in Stopping;
  `settings_changed` comes once, it is in Stopping still, and a retry stops it (`updateDue`, `onSameObject` of
  `unit_change.qnt`).
- `u4_a_setting_without_a_value_fails_a_component_at_rest`: `password` goes from `${secret:vault/key}` to a
  name that `vault` lacks. Failed with `Problem::UpdateRefused`, no hook, the rest runs (rule 17; action
  `update` of `drasilib_unit.qnt`, `failedUpdateIsAnError`). Report an earlier refusal.
- `p9_a_stop_request_waits_for_the_settings_of_a_component_at_rest`: `email` is Blocked and to run,
  `settings_changed` is at a gate; the stop request answers after it, with no `stop` hook, and `email` does
  not start when its producer comes (`requestStopBlocked` of `component_state.qnt`; `choices.md`, 6b).

## Open points for main
1. **The `restart` inside the library** (`waiting_restarts`, `ChangeDirective::Restart`,
   `UpdatePlan::restarts`). The brief of 6b keeps it "until step 13"; the plan names no end for it.
   `rec/preview.rs` already stops a reader whose producer leaves (P5, G5); by reading, not one that gets an
   input with an absent producer. It stays (drafted), or it goes, with a change in `ctl/`.
2. **A word with settings that lose the data, or that the type refuses.** The page: `replace` "keeps its
   data". Rule 61: a component that cannot keep it begins again. Today the greater loss counts, and `replace`
   turns a refusal of the type into `Loss::Data`. Choices for a refusal, for both words: refuse the request,
   or as today. Both words for one component: no source; the data goes, or the request is refused.
3. **A revision for a request with only a word.** Rule 11 and `anAcceptedDefinitionChangesSomething`: no
   change, no revision. Today it gets one, and a plan needs a journal entry; the survey (5.2) says no model
   decides. Drafted: it gets one.
4. **`begin_again` of a component without an object whose data is kept** (`disk` left, or the creation
   failed). B6 and the page: the data goes. `requestReplace`: needs an object. By reading, a plan works for
   one that waits (`rec/waits.rs`, `gives_up_the_data`); for a creation that failed for good it needs a change
   in `rec/preview.rs`.
5. **`Request::host`, and a component of a host.** The page: "Any request takes them". The code refuses both.
   Which one?
6. **What else `loses` holds.** "What is thrown away" has no type on the page (`erased_unread` is a part of
   it). Also: an entry for `Loss::None`; an isolated component (`check_isolated_update` drops the answer); a
   waiting reader whose producer comes back and that begins again (`choices.md`, choice 37); a reader of a
   removed component.
7. **An unknown name**: `Refused` at a place such as `replace[i]`, or `NotFound` (`Request::remove` has both
   today).
8. **`begin_again` with a change of a resource that the component uses**: `plan_updates` refuses every loss
   but the object there. No source on the word. **A supplied object**: a plan refuses it before acceptance;
   the models leave its change out.
9. **Survey against the code**: `cascade_rebuilds` (new objects for readers) is gone, while rule 14 still says
   "rebuilt"; the plan has `Loss`, no `PlannedLoss`; the three refusals of a later plan are gone.
