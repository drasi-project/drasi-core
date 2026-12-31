# Stage 6, step 9b: the driver applies an open change

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vi/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=5 NEXTEST_TEST_THREADS=5` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. Your share is 5 processors, also for
repeated runs: never run more than 5 test programs at once.
Your name for messages and labels is `s6-9b`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer works in the request path (`lib/src/management/request.rs`, `lib/src/lib_core/api.rs`,
  `lib/src/management/runtime/prepare.rs`, `lib/src/graph/engine/node.rs`): an object of the program. Change
  there only what the compiler forces, and in `lib/src/lib_core/api.rs` only the texts of task 11.
- One engineer works in `lib/src/graph/engine/controller/` ("to run" as one fact). You call the graph through
  `GraphControl`; change NOTHING under `lib/src/graph/engine/` but the three places of task 4 and the
  `allow` lines that name this step. If a call or a notice that you need is missing or wrong, tell `main`
  with the smallest case, and go on with the rest.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

"Rule n" is a rule of `lib/spec/rules/drasilib-as-a-unit.md`. "AoN" is all-or-nothing. `rt/` is
`lib/src/management/runtime/`, `mgmt/` is `lib/src/management/`, `ctl/` is `lib/src/graph/engine/controller/`.
The graph's half of an AoN change (step 8) is in your tree: `ctl/open_change.rs` and what it calls.

## What this step is
Example: `orders` -> `big-orders` -> `email`; `big-orders` keeps its data in the store `disk`. A host gives
`big-orders` a new setting, adds `audit` and removes `email`, with `.all_or_nothing(limit)`.
**Today** the change stays open and only a put-back ends it. **After this step** the driver has the new
objects prepared, applies the change in one step, ends it, then removes `email`. A failure puts it all back.
**The design**: rules 18 to 23, 33, 34, 52 to 61. In the models: `unit_change.qnt` has `stage`, `beginApply`,
`update`, `endChange`, `failsTheChange`, `putBack`, `timeLimit`, `withdraw`, `canRetire`; `drasilib_unit.qnt`
has `beginApply`, `canEndChange`, `endChange`, `canRemove`, `putBack`, `newInstance`.

## What is there
*What step 8 made (read it before the tasks).* The graph's half is `ctl/open_change.rs`; its tests are
`ctl/tests/open_change.rs`. Four calls of `GraphControl` (`ctl/graph_control.rs`), each `GraphResult<()>`,
each returns when the graph has TAKEN the call, not when the work is done. Each has an `allow` that names
this step: take those away, with the ones of `of_the_change`, `FailedInChange::reason` and the re-export of
`OpenChangePhase`.
- `open_change(revision, previous, desired, bindings, updates)`: the graph gets the nodes that the change adds
  (they wait, `DependencyWait::ItsChange`), and builds the new objects beside. `previous` is the configuration
  that the graph keeps meanwhile; `updates` is a `ComponentUpdateExecution` for each changed component. If it
  fails after its nodes are in the graph, the graph puts the change back by itself: wait until the registry
  shows no open change before the next open.
- `apply_change(activation)`: the graph begins the apply when all is prepared; its configuration becomes the
  one of the change in one commit, and the switches follow. The call is taken earlier too, but see task 3.
- `put_back_change()`: in every phase. A switch back needs no build. While the `stop` of a new object keeps
  failing, the graph stays in `PuttingBack` and takes no other change.
- `end_change()`: an error unless the phase is `Applied`. The kept objects are disposed. What the change
  removes is NOT removed by it: that comes with the driver's next reconcile, with the new configuration.
- The notices: `GraphControl::subscribe_registry`; each publication has `open_change:
  Option<Arc<OpenChangeStatus>>` with `revision`, `phase` (`OpenChangePhase::{Preparing, Prepared, Applying,
  Applied, PuttingBack}`), `failure: Option<FailedInChange>` (the first one; it never changes) and `waits`.
  None means that the change is over. `FailedInChange::reason()` gives `PutBackReason::Failed`.
- The graph never puts back by itself after it has told a failure. The driver does it.
- In an open change the graph asks for no confirmation of a single update (`require_confirmation` is false in
  `ctl/open_change.rs`): "The driver confirms the change at its end, and not each of its updates".
- A start, a stop and a retry of one component stay valid while the change is open.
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
- Task 6, put back what was applied, with point 6, what was switched: the store's half; tasks 3, 6 and 7;
  `putBack`, and none for a new process with data.
- Tasks 7 and 8, the end and the removals: the store's method has no caller, and the erasures wait in the
  entry; task 5; `endChange`, `canRemove`, `canRetire`.
- Task 11, a notice is the reason: `PutBackReason::Failed` is there and unused; task 6; `failsTheChange`.
- Point 5, isolation: refused until stage 9. Point 9, new values: task 8; in no model.

## Tasks
1. **The preparation begins.** After every way in which the driver learns of an open change, also after a lost
   answer of the acceptance, the graph has it, with bindings, types and resources from the change's
   configuration. The running graph keeps the one from before. The call answers "when the graph has taken it,
   not when the work is done" (`GraphControl::open_change`).
2. **No turn waits for the graph's work.** "All is prepared", "applied", a failure and "ended" are events in
   `Driver::run`, beside the time limit and the commands (the publications of
   `GraphControl::subscribe_registry`, field `open_change`). A notice of a change that
   is not open any more does nothing. No turn of an open change waits in `finish_ready_updates`.
3. **The apply.** When all is prepared, the state has a new phase and the graph is told to apply
   (`GraphControl::apply_change`; the configuration of the graph changes in one commit before the first
   switch, and never during a build). Ask for it only when the graph says `Prepared` and the store has the
   write of the next sentence.
   Also while stopped. **Before the graph is told, the store says in ONE write that the apply has begun**: the
   updates of the open entry are marked complete (`complete_updates`). The graph asks for no confirmation of
   a single update of an open change. While the change is open such a mark means "the apply has begun", not
   "carried out"; no reader may take it for more. If the stores cannot say it so, tell `main` before you add a
   stored form. Each reader of `for_the_graph` gets what is right in this
   phase: no start removes `email`, and no pruning erases the data of `audit`.
4. **The check of a build** uses the change's configuration for a build of the change, and the one from before
   for a build of the running graph. `CreationCheck::check` (`lib/src/graph/engine/specification.rs`) is told
   whether the build is one of the open change: `Operations::stage` (`ctl/staged.rs`) knows it
   (`of_the_change`), and `BuildContext` (`ctl/build.rs`) carries it to the call.
   `ManagedCreationCheck::check` (`mgmt/creation.rs`) then reads the configuration of the change or
   `for_the_graph`. These three places are your only change under `lib/src/graph/engine/`.
5. **The end, then the removals.** At "applied" the driver calls `end_change`. Only when the store has it: the
   status has no `open_change`, `settled` says `Applied`, the graph ends the change
   (`GraphControl::end_change`; the kept objects are disposed). Then the driver reconciles with the
   configuration of the change, which is what removes. Then `email` goes, its data is erased, resources that
   only it used are
   released, and readers of a removed component are restarted. `losing_their_store` and
   `drop_replaced_value_updates` have their effect here too. A lost answer of `end_change` is read first.
   **A change is open until the store has its end**: while the store refuses `end_change` the driver tries
   again, and the limit and a withdrawal can still put the change back (`timeLimit` needs only `open`).
6. **A failure puts back.** The first failure that the graph tells becomes `PutBackReason::Failed`
   (`OpenChangeStatus::failure`: a failed build, a failure with the new settings, a refused update in place,
   an old object whose `stop` used up its retries). The store has the put-back first, then the graph goes back
   (`GraphControl::put_back_change`; it has ended when a publication has no open change). The limit and a
   withdrawal do the same, in both phases. `complete_put_back`
   completes an operation only when the graph never had it, or has carried it out.
   **What the entry of a put-back says about the data** (`journal::reversal`): one that is written before the
   store says "the apply has begun" loses nothing. One that is written after it says for each component what
   the change said (rule 61: "The answer holds for the whole change, so a put-back follows it too"). In THIS
   process the graph knows what it switched: a component that was not switched keeps its data, whatever the
   entry says, and no code of the driver empties its store. A new process does not know it: see task 7.
   **A build that fails puts back at once**, also one that could pass at a second try (`stage`).
7. **Shutdown and a new process.** A shutdown in either phase leaves the mark (the graph disposes every
   object, the kept and the waiting ones too). A new process puts an open change back, and finishes the
   removals of one that has ended. When the store says
   that the apply had begun, the entry of that put-back has the losses of the change, and the new process
   carries it out as written: each component that the change makes begin again begins again, also one whose
   switch had not taken place. That is the price of a crash during the apply, in the safe direction. Find
   where a new process empties the store of a component whose update loses its data. If no code does, that
   is a finding: write its test with `ignore`, and tell `main`.
8. **Other work of the driver during the apply.** The apply is one step of the graph. A start of the instance,
   `Command::Reconcile` and the driver's own retry give the graph no configuration between the begin of the
   apply and the end (or the put-back): what they would do is due then, and no turn waits for it. A start of
   the instance is answered as accepted. New values of references that it finds are taken with that work. A
   start, a stop and a retry of ONE component stay valid.
9. **A store or a provider of the change that cannot be created** is an absent part, as a best-effort change
   treats it: the components that need it wait, the list of what needs fixing names it with its error, and
   the time limit ends the change. Say in the report what a best-effort change does there today.
10. **What needs fixing.** While a change waits for an absent part, the list names that part (`needsFixing`,
   `waitsForPart` of `drasilib_unit.qnt`). The test `u5_an_open_change_is_changing` of step 10 expected an
   empty list, because nothing was prepared then: it now expects the part, and Changing as before.
11. **The texts are true.** These say today that a change is not applied yet: in `mgmt/request.rs` the module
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

- **From Stopped or Blocked to Failed.** A damaged object that comes back at a put-back leaves its component
  Failed. The owner has not answered how the states get there. The graph's half keeps today's way; the driver
  is the same with either answer. Change nothing for it.
- The picks of `main` on the open points of the draft are in `choices.md` ("The driver applies an open change
  (stage 6, step 9b)"). The tasks above have them; where a task and that bullet differ, tell `main`.

## Not in this step
Tests while data flows: step 12b. The graph's half: step 8. An object of the program: 11. Isolation: stage 9.

## Tests
### Tests of today that change
`changed()` with `opens(HOUR)` in `rt/tests/open_change.rs` has nothing absent, so it is now applied at once.
The tests there and in `rt/tests/open_change/{put_back, refused}.rs` need a change that stays in preparation:
a gate in a build, or a part absent in both `big-orders` and `audit`. No assertion gets weaker.
`lib/tests/management/unit_change.rs` mostly uses the absent `vault`: correct its header, and see task 10.
`lib/tests/management/open_change.rs` writes the journal itself and stays. `Kept`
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
- `u5_a_new_process_puts_a_half_applied_change_back`: rule 56; a crash between two switches; each component
  that the change makes begin again begins again, and one that keeps its data keeps it.
- `u5_a_put_back_before_the_apply_erases_no_data`: the entry of the put-back has no loss.
- `u5_the_store_has_the_begin_of_the_apply_before_a_switch`: `Kept` refuses that write, and nothing is
  switched.
- `u5_the_limit_puts_back_a_change_whose_end_is_refused`: `timeLimit`; the store refuses `end_change`.
- `u5_a_start_of_the_instance_during_an_apply_is_due_after_it`: task 8; no configuration reaches the graph.
- `u5_a_resource_that_cannot_be_created_is_an_absent_part`: task 9; the list names it, the limit ends it.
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

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-9b-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-9b/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Delete what loses its last user; add no `allow`.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components --all-targets -- -D warnings` (and once for `-p drasi-lib` with `--features otel-context`), `cargo fmt -p drasi-lib -p drasi-contracts -p drasi-scripted-components -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  Your new tests and the tests of step 9a and step 10 that you changed, 20 times in a row (`--stress-count 20`,
  filter `test(/u5_/) | test(/open_change/) | test(/unit_change/)`).
  Order of the work: tasks 1 to 5 with their tests first, then 6 and 7, then 8 to 11. If your budget ends
  before the last tasks, stop at a state where every gate passes and say exactly what is left.

## Report (final message, at most 30 lines)

What you built for each task, in one line each. How the store says that the apply has begun. What the entry of a put-back says about the data, and where a new process carries it out. Each test of step 9a or step 10 whose change you prepared anew, with the way (a gate or an absent part). Each call or notice of the graph that was missing or wrong. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 150 minutes.
