# Stage 6, step 13: `replace`, `begin_again`, and what a preview says is lost

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vs/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tf`.
Four engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=6 NEXTEST_TEST_THREADS=6` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`.
Your name for messages and labels is `s6-13`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- An engineer of stage 6 (`s6-6cr`) works in `graph-runner/` and `graph-flow/`, and engineers of stage 7 in
  `graph-runner/`, `graph-flow/` and `components/scripted/`. You change nothing there.
- The controller (`lib/src/graph/engine/controller/`) gets its next writer right after you. You change
  nothing there: a word that needs a change there is reported, with the smallest case that shows it.
- One engineer (`r82`) writes new test files under `components/test-graph/tests/random_runs/`. Not yours.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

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
   refused before anything is stored, as today.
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
   plans of the preview and from no second judgement. It has an entry only for a component that loses
   something: none for `Loss::None`. A removed component loses its data. When a component
   begins again, every reader after it is listed with `Loss::Data`, whatever its own plan says (rule 14, B7).
   A bootstrap provider is no sender (K2), so it brings no reader in.
9. **`restart` as a word of a request goes**, with the arms of `finish_directives` that only a request could
   reach. `waiting_restarts` stays: see "Decided for you".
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
- **The loss of a plan is the greatest of what asks for one**: the word, the answer of the type to the change
  of settings, and the plan that it replaces. So `.replace` with settings whose change loses the data loses
  the data (rule 61), and both words for one component lose the data. Nothing is refused for it.
- **A word with settings that the type cannot assess** (its `plan_update` answers with an error): the request
  asks for a new object, so the component gets one and begins again (`Loss::Data`), as `replace` does today,
  for both words. Without a word such an update is refused by the component (rule 17), as today.
- **A request with only a word gets a revision**, as today: the word is accepted work, and the stored change
  is its record. Rule 11 speaks of a definition that changes nothing; no model has the words.
- **`waiting_restarts`, `ChangeDirective::Restart` and `UpdatePlan::restarts` stay**: the library's own restart
  of a reader that a request makes wait. Taking it out needs a change in `ctl/`, which is not yours. Only
  `restart` as a word of a request goes.
- **A component without an object.** `replace` is accepted and does nothing (above). `begin_again` of a
  component that waits and whose data is kept throws the data away (B6): a plan does that, by reading
  (`rec/waits.rs`, `gives_up_the_data`). For a creation that failed for good the plan would be refused in
  `rec/preview.rs`: send none, write the test for it with `#[ignore = "B6: begin_again of a component whose
  creation failed for good needs a change in reconcile/preview.rs"]`, and report it.
- **A component whose object the program supplied, and a request of the host's own kind (`Request::host`):**
  both words are refused before acceptance, as the code has it. The graph cannot build an object that only
  the program can make. The error names the component and says so. Step 11 comes back to it.
- **An unknown name** is refused at its place in the request (`replace[i]`, `begin_again[i]`), as
  `directive_ids` does today: it is a fault of the request's own entries (rule 8). Leave `Request::remove`.
- **`begin_again` in a request that also changes a resource that the component uses** stays refused, as
  `plan_updates` refuses every loss but the object there. The error says that the two go in two requests.
- **What `loses` lists**: (a) each component with a plan that loses something, with that loss; (b) a removed
  component, with `Loss::Data`; (c) each reader, at any distance, of a component that this change makes
  begin again, with `Loss::Data` (rule 14, B7). An isolated component is listed by the answer of its type:
  keep the answer that `check_isolated_update` drops. A reader of a removed component is not listed: it stops
  and keeps what it has (P5). A waiting reader whose producer comes back with this change is listed only if
  the preview can know it from what it has; if not, leave it and report. `PlannedLoss` has no third field in
  this step: what a removal throws away stays where the preview has it today.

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


## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-13-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-13/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Delete what loses its last user; add no `allow`.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --all-targets -- -D warnings` (and once for `-p drasi-lib` with `--features otel-context`, and `cargo nextest run --locked -p drasi-contracts --features schema`), `cargo fmt -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The new tests 20 times in a row: `cargo nextest run --locked -p drasi-lib -E 'test(/replace/) | test(/begin_again/) | test(/a_word/) | test(/a_preview_says/) | test(/at_rest/) | test(/whose_stop_failed/)' --stress-count 20`.

## Report (final message, at most 30 lines)

The call site first: one request with each word, and a preview with its `loses`, as a host writes them. What you built for each task, in one line each. The final form of `PlannedLoss` and of the stored word. Each of the four tests of step 6b: passes, or ignored with its cause. Each thing that needs a change in the controller, with the smallest case. What step 10 (the words of the host) must know of `request.rs`. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 200 minutes.
