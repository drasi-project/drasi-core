# Stage 6, step 9: an open change in the driver
Short names: `rt/` is `lib/src/management/runtime/`, `ctl/` is `lib/src/graph/engine/controller/`. "Rule n" is
a rule of `lib/spec/rules/drasilib-as-a-unit.md`. "AoN" is all-or-nothing. `[step 8: ...]` marks what step 8
makes and this draft could not read. "Open n" is a point at the end.

## What this step is
Example: `orders` -> `big-orders` -> `email`; `big-orders` keeps its data in the store `disk`. One AoN change
gives `big-orders` a setting that needs a new object, adds `audit`, and removes `email`. `audit` fails when it
starts. The configuration from before must come back, and `email` must still have all its data.
**Today** every request is best effort. The store can keep an open change, but only tests make one. The driver
commits, schedules the erasure of `email` in the same breath, and carries out the whole change in one turn.
**The design**: rules 11, 18, 20 to 23, 33, 34, 52 to 61; register lines 92, 94, 95, 96. Read them first, and:
- `drasilib_unit.qnt`: `answer` (its order: repeated, fault, revision, in progress, unchanged, accepted),
  `accept`, `beginApply`, `endChange`, `putBack`, `timeLimit`, `withdraw`, `shutdown`, `newInstance`.
- `unit_change.qnt`: `apply`, `ask`, `stage`, `beginApply`, `endChange`, `timeLimit`, `withdraw`, `canRetire`.
**This step** makes the driver's half: it opens the change in the store, leads the graph through prepare,
apply and end, and puts it back as a new revision. Step 8 made the graph's half. Step 10 has the words.

## What is there
- `lib/src/management/journal.rs`: `reversal(change, request_id, reason)` makes the entry of a put-back: the
  next revision, best effort, no update plans, no directives. `open_after` refuses every entry but that one
  while a change is open. `StoredConfiguration::commit` makes void what the reversed entry still had to do;
  `StoredConfiguration::end_change` clears the mark and keeps the erasures pending.
- `lib/src/management/store.rs`: `CommittedConfiguration::open_change()` gives `OpenChange { revision,
  previous }`; `ConfigurationSession::end_change`; `ManagementError::{ChangeInProgress, ChangeNotOpen}`.
- `rt/driver.rs`: `Driver::commit_prepared` is the one place of acceptance and writes
  `ChangeMode::BestEffort`. `Driver::adopt_committed` puts every pending `DirectiveAction::Erase` into
  `pending_deprovision`; `Driver::accept` (`rt/prepare.rs`) does it for deleted ones too.
- `Driver::reconcile_active` gives `basis.current.desired` to the graph through `Driver::realize`, which calls
  `GraphControl::reconcile_components`. Who calls it: a request, a `Reconcile`, the open of an instance, and
  the graph's own retries (`own_retry` in `Driver::run`). Each would carry out an open change as best effort.
- `Driver::refresh_committed` takes an update that is no longer pending in the store as completed, and calls
  `GraphControl::confirm_updates`. After a put-back the void updates are no longer pending either.
- `Driver::run`: one `Turn` owns the `Driver`; the others wait, so a withdrawal behind the change would never
  end it. `Reads::serve` (`rt/serve.rs`) decides for each `Command`, with no wildcard arm.
- `Driver::resolve_for_start` commits a revision when a start finds new values for references.
  `Basis::waiting_restarts` (`rt/apply.rs`) adds a `Restart` for a reader of a component that is removed.
- `rt/handle.rs`: `Management::open` builds the driver and reconciles at once. The host API uses
  `accept_found`, `apply_definition` and `restore_snapshot`.
- `lib/src/management/pruning.rs`: at each start, `prune` erases the data of owners that the accepted
  configuration does not have. It spares only the components with a pending erasure, not their resources.
- No code has a time limit of a change or a withdrawal. The contract asks no object if it can take an update:
  `Component::loses` is a question to the type, and `Basis::plan_updates` asks it before the commit.

## Tasks
1. **A request says its mode.** Inside the driver a request is best effort, or AoN with a time limit. Best
   effort stays as it is. The internal entries of `rt/handle.rs` for a definition and for a snapshot take the
   mode (rule 28).
2. **Acceptance.** An AoN request passes the same checks as any other, and is committed with
   `ChangeMode::AllOrNothing`: entry and mark in one write. The receipt comes at acceptance. One that changes
   nothing opens none (rule 11).
3. **An open change is a state of the driver, not a turn.** New file `rt/open_change.rs`. It has the revision,
   the phase and the end of the limit. The loop serves commands between its steps and while it waits for the
   graph. A withdrawal, the limit and a shutdown reach the driver in every phase.
4. **Every other definition is refused at once** with `ChangeInProgress` and the revision of the open change
   (rule 53): also a partial one, a host's own, a snapshot restore, a supplied object and "make permanent".
   The order of `answer` holds: a repeated request gets its receipt, a fault and a wrong revision are told
   first, and an unchanged definition is refused too. Reads, previews, saving a snapshot, and start, stop and
   retry of a component stay valid.
5. **Prepare, ask, apply.** The driver calls `[step 8: open]` with the configuration before and after. When
   the graph says that all is prepared and every asked component agreed (open 3), it calls `[step 8: apply]`.
   A failed build or a "no" puts the change back. A wait does not (33).
6. **Nothing else carries the change out.** While a change is open, no `Reconcile`, no own retry and no start
   gives the accepted configuration to `reconcile_components`. The graph's own retries go on, for the
   configuration that it has now (rule 58).
7. **The end.** When the graph says that every step is done, the driver writes `end_change` first. Only then
   it calls `[step 8: end]` and begins the removals. A Blocked component does not hold the end (rule 59).
8. **Removals last** (rule 34, `removalsAreLast`). Until the mark is cleared nothing of `email` is erased:
   neither place that fills `pending_deprovision` acts on it, no directive erases, and the pruning takes what
   the open change removes, its resources too, as still in the configuration (`putBackErasesNoData`). After
   the mark is cleared no put-back is possible, and a withdrawal is answered with `ChangeNotOpen`.
9. **The put-back is a revision.** One function for every cause: `PutBackReason::{Failed, TimeLimit,
   Withdrawn, NewInstance}`. It commits `reversal` of the open entry, adopts it, and calls `[step 8: put
   back]`. The new revision gives exactly the configuration from before (`putBackRestoresTheConfiguration`).
   `audit` leaves with its data. The answer about the data of the change holds here too (rule 61; open 6).
10. **A void update is never confirmed as carried out.** `refresh_committed` tells a completed update from one
    that a put-back made void.
11. **The notice.** `[step 8: the notice]` becomes `PutBackReason::Failed { component, cause }`, with the
    component that failed first. A failure from before the apply does not end the change (rule 55).
12. **The time limit.** Every open change has one (`everyOpenChangeHasATimeLimit`), in both phases.
13. **The withdrawal.** A new internal entry `Management::withdraw(revision)`. It answers with the revision
    that put the change back. Another revision than the open one, or none open, is `ChangeNotOpen`.
14. **A shutdown of an open change** puts nothing back. The store keeps the mark (`shutdown`).
15. **A new process** (rule 56). `Management::open` finds the mark and puts the change back with `NewInstance`
    before its first reconcile and before any start or pruning. A cleared mark: it finishes the removals.
16. **An uncertain store.** When the answer of `commit` or `end_change` is lost, the driver reads the store
    before its next step, as it does today for a commit. No removal begins, and the graph does not go back,
    before the store has confirmed the write.
17. **Refusals before acceptance**, each at its place in the request: `replace`, `begin_again` and another
    kind under one name (open 1, 2), and a resource in use that would be built again.
18. **The stack.** Box what this adds. Measure the stack border before and after.
19. **The text.** Correct in `lib/AGENTS.md`: "DrasiLib has no all-or-nothing change and no put-back", "every
    request still commits a best-effort change, and no code but tests makes an open one", and the driver line.

Items of the controller that this step calls: `[step 8: open]`, `[step 8: apply]`, `[step 8: put back]`,
`[step 8: end]`, `[step 8: the notice]`, and as today `GraphControl::{reconcile_components, completed_updates,
confirm_updates, assess_component_update, update_observations}`. It changes nothing in `ctl/`.
Entries that step 10 calls: `Management::apply_definition` and `Management::restore_snapshot` with the mode,
`Management::withdraw`, and the entries (`reverses`, `reason`) for `settled`.

## Decided for you
- "The mark is cleared when the change is applied, before its removals begin"; "a new process puts back every
  change that it finds open, and finishes the removals of one that it finds closed" (`choices.md`, 51).
- "A put-back makes void what the change it reverses still had to do: its updates are not applied and what it
  deleted is not erased"; "A snapshot never has an open change" (`choices.md`, 52).
- A staged build that waits for a part holds the apply until the limit or a withdrawal (`choices.md`, 55).
- "A resource that a change removes is released with the removals, last"; one that a built component uses and
  that the change would build again is "refused before acceptance (step 9)" (55).
- "The words `replace` and "begin again" inside an all-or-nothing change are refused until step 9 decides
  them" (55). No rule decides them (open 1), so they stay refused.

## Not in this step
The words of the host (`.all_or_nothing(limit)`, `core.withdraw(revision)`), `changeTimeLimitMs`,
`ChangeEnd::PutBack` and the errors of the page (10); an object of the program (11); a change while data flows
(12); a logged graph; any change in `ctl/`.

## Tests
Today's public API has no word for an AoN request, so the tests of this step drive `Management` in a new file
`rt/tests/open_change.rs`, with scripted components, gates and no sleep. A test in `lib/tests/` can only open
an instance on a `KeptStore` whose journal already has an open change: the last two.
- `u5_an_applied_change_ends_and_its_mark_is_cleared`: `anAppliedChangeIsWhole`.
- `u5_a_failed_build_puts_the_change_back`: a new revision, `reverses` set; no running object is touched (23).
- `u5_a_failure_with_the_new_settings_puts_the_change_back`: `audit` fails at its start; the entry names it
  and its cause (55, `aFailureWithTheNewSettingsPutsTheChangeBack`).
- `u5_an_earlier_failure_does_not_put_the_change_back`: 55, `anEarlierFailureDoesNotFailTheChange`.
- `u5_a_change_that_waits_ends_at_its_limit`: `anOpenChangeDoesNotWaitWithoutEnd` (33, 52).
- `u5_a_blocked_component_does_not_hold_the_change`: 59.
- `u5_a_withdrawal_puts_the_change_back_in_each_phase`: a gate in the build, a gate in `start`; after the end,
  and with another revision, it is `ChangeNotOpen` (52).
- `u5_every_other_definition_is_refused_while_a_change_is_open`: each kind, at once; a repeated request gets
  its receipt (11, 53, `aRefusalHasItsCause`).
- `u5_removals_begin_after_the_end`: no hook of `email` before the mark is cleared (34, `removalsAreLast`).
- `u5_a_put_back_keeps_the_data_of_what_was_to_be_removed`: also `disk` when only `email` used it and the
  instance starts meanwhile (`putBackErasesNoData`).
- `u5_a_retry_does_not_carry_out_a_change_that_is_prepared`: 58, `nothingIsAppliedWhilePreparing`.
- `u5_a_lost_answer_of_the_store_at_a_put_back_and_at_the_end`: one put-back entry; no early removal.
- `u5_a_shutdown_leaves_the_change_open_in_the_store`: `shutdown`; it puts nothing back.
- `u5_a_new_process_puts_an_open_change_back`: before any build, once; reason `NewInstance` (56).
- `u5_a_new_process_finishes_the_removals_of_a_closed_change`: 56.

## Open points for main
1. **`replace` and `begin_again` in an AoN change.** The models have no such words. (a) Refuse, also in the
   page of the host; (b) take them as a plan that loses the object or the data (rules 54, 61 fit; step 13
   makes such plans). Related: `waiting_restarts` adds a `Restart` by itself for a reader of a removed
   component. (a) must not refuse that one, and it belongs to the removals.
2. **Another kind under one name.** The models have one node for a name. Here the old one leaves last and the
   new one enters first, so two have the name. (a) Refuse; (b) a rule for it first.
3. **The question of `ask`.** Rule 23 and both models ask each running object if it can take its update. The
   contract has no such hook, and step 8's draft has no task for it. (a) The answer of the type before the
   commit counts as the question (a "no" is then a refusal); (b) a new hook, and work in `ctl/`.
4. **New values of references at a start** (`resolve_for_start`) in an open change: the store refuses its
   commit. (a) Refuse the start; (b) use the values and store nothing until the end. The model lets it start.
5. **Isolation groups.** `rt/isolated.rs` sends a child instance its share, with no way to prepare one or to
   put one back. `plan.md` gives them to stage 9. (a) Refuse an AoN change that reaches one before acceptance;
   (b) leave the group out of the promise.
6. **The losses at a put-back.** `reversal` has no plans ("a put-back plans its own"), and by rule 61 the
   answer holds for the whole change. A new process has it only in the plans of the reversed entry. (a) Copy
   the loss into the entry of the put-back; (b) read it from the reversed entry.
7. **The request ID of a put-back.** The model writes 0; the code needs one that is used by nobody. (a)
   `new_request_id`; (b) an ID made from the revision.
8. **The default limit.** The page has 60000 ms with `changeTimeLimitMs`, which is step 10. Here: (a) the
   limit is required; (b) a constant now. No rule says from when it counts: from acceptance, or without the
   time in which the instance is stopped.
9. **A put-back that the store refuses to write.** The model does both in one step. (a) The graph waits in the
   open change and the write is tried again; (b) the graph goes back first. Task 16 excludes (b): confirm.
10. **The owner's question on Stopped or Blocked to Failed.** The driver is the same with either answer. Only
    the states after a put-back of a damaged object differ.
11. **Size.** 19 tasks and 15 tests against 700 lines and 6 tests in the survey. Split off 12 to 15?
12. **Survey against the code of today.** The stored form (step 1) and a loop that serves during a change
    (step 7) are there now.
