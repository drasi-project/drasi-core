# Stage 6, step 9a: an open all-or-nothing change in the driver and the store

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vu/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tf`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=6 NEXTEST_TEST_THREADS=6` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`.
Your name for messages and labels is `s6-9a`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer (`s6-6cl`) works in `ctl/` (all of it), in `lib/tests/management/active_and_staged.rs` and
  `drasilib_unit.rs`, and changes ONE function of `rt/update_planning.rs` (`loss_by_word`). Leave that
  function and those files as they are; you change nothing in `ctl/`.
- Engineers of stage 7 work in `graph-runner/`, `graph-flow/` and `components/scripted/`. You change nothing
  there.
- One engineer (`r82`) writes new test files under `components/test-graph/tests/random_runs/`. Not yours.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

Short names: `rt/` is `lib/src/management/runtime/`, `ctl/` is `lib/src/graph/engine/controller/`. "Rule n" is
a rule of `lib/spec/rules/drasilib-as-a-unit.md`. "AoN" is all-or-nothing.

## What this step is

Example: `orders` -> `big-orders` -> `email`; `big-orders` keeps its data in the store `disk`. One AoN change
gives `big-orders` a setting that needs a new object, adds `audit`, and removes `email`.
**Today** every request is best effort. The store can keep an open change, but only tests make one. The
driver commits, schedules the erasure of `email` in the same breath, and carries the change out in one turn.
**The design**: rules 11, 18, 20 to 23, 33, 34, 52 to 61 (read them first), and the models:
`drasilib_unit.qnt` (`answer` with its order: repeated, fault, revision, in progress, unchanged, accepted;
`accept`, `putBack`, `timeLimit`, `withdraw`, `shutdown`, `newInstance`) and `unit_change.qnt` (`timeLimit`,
`withdraw`, and the properties that the tests below name).
**An AoN change has two halves.** The graph's half (new objects built as staged objects, the old ones kept,
the switch back) is another step and is NOT in your tree. **This step is the driver's half that needs only
the store**: a request has a mode; an AoN request is accepted as an open change; the open change is a state
of the driver; every other definition is refused; nothing of the change reaches the graph; the put-back is a
revision; the time limit; the withdrawal; a shutdown; a new process. After this step an AoN change is
accepted, stays in its preparation, and ends only by a put-back (limit, withdrawal, new process). The step
after it adds the preparation with the graph, the apply, the end, the removals and the notice of a failure.
No host can send an AoN request yet: the words of the host are a later step.

## What is there (checked in your tree)

- `lib/src/management/journal.rs`: `reversal(change, request_id, reason)` makes the entry of a put-back: the
  next revision, best effort, no update plans, no directives. `open_after` refuses every entry but that one
  while a change is open. `StoredConfiguration::commit` makes void what the reversed entry still had to do;
  `StoredConfiguration::end_change` clears the mark and keeps the erasures pending.
- `lib/src/management/store.rs`: `CommittedConfiguration::open_change()` gives `OpenChange { revision,
  previous }` (`previous` is the configuration before it); `ConfigurationSession::end_change`;
  `ManagementError::{ChangeInProgress, ChangeNotOpen}`.
- `drasi_contracts::configuration_change`: `ChangeMode::{BestEffort, AllOrNothing}`;
  `PutBackReason::{Failed { component, cause }, TimeLimit, Withdrawn, NewInstance}`.
- `rt/driver.rs`: `Driver::commit_prepared` is the one place of acceptance and writes
  `ChangeMode::BestEffort`. `Driver::adopt_committed` puts every pending `DirectiveAction::Erase` into
  `pending_deprovision`; `Driver::accept` (`rt/prepare.rs`) does it for deleted ones too.
- `Driver::reconcile_active` gives `basis.current.desired` to the graph through `Driver::realize`, which calls
  `GraphControl::reconcile_components`. Who calls it: a request, a `Reconcile`, the open of an instance, and
  the graph's own retries (`own_retry` in `Driver::run`). Each would carry an open change out as best effort.
- `Driver::refresh_committed` takes an update that is no longer pending in the store as completed, and calls
  `GraphControl::confirm_updates`. After a put-back the void updates are no longer pending either.
- `Driver::run`: one `Turn` (`rt/serve.rs`) owns the `Driver`; the others wait, so a withdrawal behind a
  change that takes a whole turn would never end it. `Reads::serve` decides for each `Command`, with no
  wildcard arm.
- `Driver::resolve_for_start` commits a revision when a start finds new values for references.
  `Basis::waiting_restarts` (`rt/apply.rs`) adds a restart for a reader of a component that is removed.
- `rt/handle.rs`: `Management::open` builds the driver and reconciles at once. The host API uses
  `accept_found`, `apply_definition` and `restore_snapshot`.
- `lib/src/management/pruning.rs`: at each start, `prune` erases the data of owners that the accepted
  configuration does not have. It spares the components with a pending erasure, but not their resources.
- No code has a time limit of a change or a withdrawal.

## Tasks

**The call site comes first** in your report: how the code inside DrasiLib sends an AoN request with a limit
and withdraws it (the internal entries; a later step gives them the words of a host).

1. **A request says its mode.** Inside the driver a request is best effort, or AoN with a time limit. Best
   effort stays as it is. The internal entries of `rt/handle.rs` for a definition and for a snapshot take the
   mode (rule 28). The limit is always given here; the default of a host comes with the words of the host.
2. **Acceptance.** An AoN request passes the same checks as any other, and is committed with
   `ChangeMode::AllOrNothing`: entry and mark in one write. The receipt comes at acceptance. One that changes
   nothing opens none (rule 11).
3. **An open change is a state of the driver, not a turn.** New file `rt/open_change.rs`. It has the revision,
   the phase and the end of the limit. The loop serves commands while a change is open. A withdrawal, the
   limit and a shutdown reach the driver in every phase. In this step the only phase is the preparation.
   Write ONE function there that is the place where the next step asks the graph to prepare and then
   applies; in this step it does nothing, and its comment says so in one line.
4. **Every other definition is refused at once** with `ChangeInProgress` and the revision of the open change
   (rule 53): also a partial one, a host's own, a snapshot restore, a supplied object and "make permanent".
   The order of `answer` holds: a repeated request gets its receipt, a fault and a wrong revision are told
   first, and an unchanged definition is refused too. Reads, previews, saving a snapshot, and start, stop and
   retry of a component stay valid.
5. **Nothing of the change reaches the graph** (rule 58, `nothingIsAppliedWhilePreparing`). While a change
   is open, every caller of `reconcile_active` and every start gives the graph the configuration from
   BEFORE the change. The graph's own retries go on, with that configuration: a component that is in the
   graph and not built yet is built from its settings from before the change.
6. **No removal while a change is open** (rule 34, `removalsAreLast`, `putBackErasesNoData`). Nothing of
   `email` is erased: neither place that fills `pending_deprovision` acts on it, no directive erases, and the
   pruning at a start takes what the open change removes, its resources too, as still in the configuration.
7. **The put-back is a revision** (rule 22). One function for every cause. It writes `reversal` of the open
   entry to the store FIRST, then adopts it; the graph, which has the configuration from before, has
   nothing to undo in this step. The new revision gives exactly the configuration from before
   (`putBackRestoresTheConfiguration`). `audit`, which the change added, is in no configuration any more.
8. **A void update is never confirmed as carried out.** `refresh_committed` tells an update that was
   completed from one that a put-back made void.
9. **The time limit** (rules 33, 52; `everyOpenChangeHasATimeLimit`). When it passes, the change is put back
   with `PutBackReason::TimeLimit`. It counts from the acceptance, by the clock of the runtime (so a test
   with a paused clock moves it), also while the instance is stopped.
10. **The withdrawal** (rule 52). A new internal entry `Management::withdraw(revision)`. It answers with the
    revision that put the change back. Another revision than the open one, or none open, is `ChangeNotOpen`.
11. **A shutdown of an open change** puts nothing back. The store keeps the mark (`shutdown`).
12. **A new process** (rule 56, `newInstance`). `Management::open` finds the mark and puts the change back
    with `PutBackReason::NewInstance` before its first reconcile and before any start or pruning. For a
    change whose mark is cleared it finishes the removals, as it does for a best-effort change today.
13. **An uncertain store.** When the answer of a `commit` is lost, the driver reads the store before its next
    step, as it does today for a commit. A put-back that the store does not take leaves the change open, and
    the write is tried again; nothing else happens before the store has it.
14. **Refusals before acceptance**, each at its place in the request and with its cause in words: an AoN
    request with the word `replace` or `begin_again`; one that puts another kind of component under a name
    that is in the graph; one that would build again a resource that a built component uses. The restart
    that `waiting_restarts` adds is no word of the request and is not refused.
15. **A start while a change is open** that finds new values for references uses them and writes no revision
    (the store takes only the put-back then). The next start after the change has ended writes them, as
    today. An open of the instance does the same already.
16. **The stack.** Box what this adds to the future of the driver. Measure the size of that future before
    and after, and give both numbers.
17. **The text.** Correct in `lib/AGENTS.md`: "DrasiLib has no all-or-nothing change and no put-back", and
    what the file says of the driver and of an open change. Say what is true after this step: the driver's
    half is there, the graph's half is not, so no AoN change is applied yet.

## Decided for you

- **A put-back erases no data, and after it the store has the pending work that it had before the change**
  (`putBackErasesNoData`). The update of the put-back entry for a component of the restored configuration
  says that the component keeps its data; no type is asked again. The commit of an AoN change closes no
  earlier update; `end_change` closes what the ended entry replaces; the entry that reverses closes only
  the work of the entry that it reverses. (Corrected by `main` on 2026-12-31 after a question of `s6-9a`.)
- **The request ID of a put-back is made from the revision that it reverses**, so two attempts to write the
  same put-back are one request (rule 11), also after a lost answer and in a new process.
- **The question to a running object** (rule 23) is the standard method of rule 61, which
  `Basis::plan_updates` asks before the commit. A "no" there refuses the request, and nothing is opened. Add
  no other question.
- "The mark is cleared when the change is applied, before its removals begin"; "a new process puts back every
  change that it finds open, and finishes the removals of one that it finds closed" (`choices.md`).
- "A put-back makes void what the change it reverses still had to do: its updates are not applied and what it
  deleted is not erased"; "A snapshot never has an open change" (`choices.md`).
- A definition that asks for an isolation group is refused today, so such a group needs nothing here.
- No model has more than one open change at a time.

## Not in this step

Any call into `ctl/` that is not there today, and any change in `ctl/`. The preparation with the graph, the
apply, the end of an applied change, the removals after it, `PutBackReason::Failed`. The words of the host
(`.all_or_nothing(limit)`, `core.withdraw(revision)`, `changeTimeLimitMs`, the errors of the page). An object
of the program. A logged graph. Any change of a model, a property or a rule.

## Tests

Today's public API has no word for an AoN request, so the tests drive `Management` in a new file
`rt/tests/open_change.rs`, with scripted components, gates and no sleep. The last two are in a new file
`lib/tests/management/open_change.rs` (one `mod` line in `main.rs`): they open an instance on a kept store
whose journal already has the change.
- `u5_an_all_or_nothing_request_opens_a_change`: receipt, mode and mark; one that changes nothing opens none.
- `u5_every_other_definition_is_refused_while_a_change_is_open`: each kind, at once; a repeated request gets
  its receipt (11, 53, `aRefusalHasItsCause`).
- `u5_reads_and_component_requests_stay_valid_while_a_change_is_open` (53).
- `u5_nothing_of_an_open_change_reaches_the_graph`: after a reconcile, a retry of the graph and a start, the
  graph has the configuration from before, and `big-orders` has its old setting (58).
- `u5_no_removal_begins_while_a_change_is_open`: no hook of `email` (34, `removalsAreLast`).
- `u5_a_withdrawal_puts_the_change_back`: a new revision with `reverses` and `Withdrawn`; the configuration is
  the one from before; another revision, and a second withdrawal, are `ChangeNotOpen` (52).
- `u5_a_change_that_waits_ends_at_its_limit`: `TimeLimit` (33, 52, `anOpenChangeDoesNotWaitWithoutEnd`); also
  with the instance stopped.
- `u5_a_put_back_keeps_the_data_of_what_was_to_be_removed`: also `disk` when only `email` used it and the
  instance starts meanwhile (`putBackErasesNoData`).
- `u5_a_put_back_loses_no_data`: also with a crash between the two writes of a put-back.
- `u5_an_unfinished_update_stays_pending_through_a_put_back`; `u5_an_unfinished_update_can_finish_while_a_
  change_is_open`.
- `u5_a_preview_of_an_all_or_nothing_request_opens_nothing` (12).
- `u5_a_void_update_is_not_confirmed_as_carried_out`.
- `u5_a_lost_answer_of_the_store_at_a_put_back`: one put-back entry; and a store that refuses the write once.
- `u5_a_word_is_refused_in_an_all_or_nothing_request`; `u5_another_kind_under_one_name_is_refused`;
  `u5_a_resource_in_use_that_would_be_built_again_is_refused`; and the library's own restart is not refused.
- `u5_a_start_during_an_open_change_writes_no_revision`.
- `u5_a_shutdown_leaves_the_change_open_in_the_store` (`shutdown`).
- `u5_a_new_process_puts_an_open_change_back`: before any build, once; reason `NewInstance` (56).
- `u5_a_new_process_finishes_the_removals_of_a_closed_change` (56). If such a journal cannot be written
  without the end of an applied change, leave this test out and say so in the report.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-9a-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-9a/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --tests` and only the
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
  `cargo clippy --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The new tests 20 times in a row: `cargo nextest run --locked -p drasi-lib -E 'test(/u5_/) | test(/open_change/)' --stress-count 20`.

## Report (final message, at most 30 lines)

The call site first: an AoN request with a limit and a withdrawal, as the code inside DrasiLib writes them. What you built for each task, in one line each. The one function where the next step calls the graph: its name and what it gets. How the graph is given the configuration from before while a change is open (each caller). The two sizes of the future of the driver. Each fault of today's code that a test of yours now shows. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 240 minutes.
