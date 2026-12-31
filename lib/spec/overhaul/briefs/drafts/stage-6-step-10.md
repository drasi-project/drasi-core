# Stage 6, step 10: the words of the host for a change
"Rule n" is a rule of `lib/spec/rules/drasilib-as-a-unit.md`. "The page" is `lib/spec/overhaul/call-sites.md`.
"AoN" is all-or-nothing. `[step 9a: ...]` and `[step 9b: ...]` mark what those steps make.

## What this step is
Example: `orders` -> `big-orders` -> `email`; `big-orders` keeps its data in the store `disk`. A host gives
`big-orders` a new setting and removes `email`, and wants both or none.
**Today** a host has no word for that, `settled` knows two ends (`Applied`, `Replaced`), and no change can be
withdrawn. Step 9a made the inside of all this.
**The design**: rules 11, 12, 16, 18 to 23, 28, 33, 34, 52 to 61. Read them first, and in the models:
- `drasilib_unit.qnt`: `answer` (its order: repeated, fault, revision, in progress, unchanged, accepted),
  `putBack`, `timeLimit`, `withdraw`, `newInstance`, `changing` (Changing while a change is open).
- `unit_change.qnt`: `timeLimit`, `withdraw`, `aWithdrawalPutsTheChangeBack`.
**The call site** (the page, 3.1; follow it word for word):
```rust
let change = core.apply(definition).all_or_nothing(Duration::from_secs(60)).await?;
match core.settled(change.revision).await?.ended {
    ChangeEnd::Applied => println!("in use"),
    ChangeEnd::PutBack { revision, reason } => println!("back as before, at {revision}: {reason}"),
    ChangeEnd::Replaced { by } => println!("a later change took its place: {by}"),
}
core.withdraw(change.revision).await?;        // returns the revision that put it back
core.apply_snapshot("before-sale").all_or_nothing(Duration::from_secs(60)).await?;
```
**This step** makes these words, two errors, the default limit of an instance and the tests of U5. It changes
nothing in the driver or in the graph. Step 11 brings an object of the program.

## What is there
- `lib/src/management/request.rs`: `ChangeRequest<'a, T>` has the words `request_id`, `expected_revision`,
  `replace`, `begin_again`, `options`, `provide`, and none for AoN. The field `mode` of `RequestOptions` is
  whole definition or merge.
- `lib/src/management/apply.rs`: `ApplyOptions { mode, request_id, expected_revision, replace, begin_again }`.
  `ApplyOutcome { receipt, change, findings }`, with `revision()` as a METHOD, made in `ApplyOutcome::new`.
- `.revision()` is on 89 lines of `lib/src`, `lib/tests` and `lib/benches`, 81 in `lib/tests/management/`.
- `lib/src/lib_core/api.rs`: `DrasiLib::carry_out` sends a request on three ways: `Management::accept_found`
  (a supplied batch), `restore_snapshot`, `apply_definition` (all others). `preview_action` calls
  `preview_definition`. All end in `DrasiError::answer_for`.
- `DrasiLib::settled` (same file) waits until the graph is Settled and no accepted update is pending. Then it
  says `Replaced { by }` when a later revision is accepted, else `Applied`. It never looks at the journal or
  at `CommittedConfiguration::open_change()`. An open change that only adds `audit` has no pending update.
- `status_of` (same file) makes `InstanceStatus::change` from the graph and from `ManagementStatus::applied`.
- `lib/src/status.rs`: `ChangeEnd::{Applied, Replaced { by }}`. `PutBackReason` is exported from here already,
  with its four values and with `Display` (`components/contracts/src/configuration_change.rs`).
- The journal has all that `settled` needs: `ConfigurationChange::{mode, reverses, reason}`, read with
  `Management::configuration_changes(after)`. The entry that reverses is the next one (`reversal` in
  `journal.rs`, `onlyAllOrNothingIsPutBack`). The memory store keeps 1,024 entries
  (`MEMORY_JOURNAL_RETENTION`); for older ones it answers `ManagementError::ChangesNotRetained`.
- `ManagementError::{ChangeInProgress { revision }, ChangeNotOpen { revision }}` exist (`store.rs`).
  `DrasiError::answer` (`lib/src/error.rs`) has no case for them, so a host would read `DrasiError::Store`.
- The limits of an instance: `InstanceSettings` (`components/contracts/src/definition/entries.rs`) has six;
  `Settings::instance` (`lib/src/definition/settings.rs`) resolves their references by a list of keys;
  `runtime_settings` in `lib/src/builder.rs` copies them to `RuntimeConfig` (`lib/src/config/runtime.rs`),
  which a host reads with `core.settings()`; `RuntimeConfig::validate` refuses zero and what no clock can
  hold. All are read at the build of the instance. Neither `changeTimeLimitMs` nor `retryLimit` is there.
- Two schemas are generated and compared by tests: `components/contracts/schemas/graph-definition.schema.json`
  and `configuration-change.schema.json` (`DRASI_UPDATE_SCHEMAS=1` writes them).
- `lib/tests/support/kept_store.rs`, `KeptStore::snapshot` saves `load()`, with the open change in it.
  `StoredConfiguration::snapshot` leaves it out: a snapshot never has an open change (`choices.md`).
- `lib/spec/overhaul/api_surface.py` compares only names of methods of `DrasiLib` and its builder. Today:
  `withdraw`, `add_plugins` and `with_graph` missing, `apply_operations` too many. This step takes `withdraw`
  off that list. It sees no words of a request, errors or fields.

## Tasks
1. **A request says which of the two it is** (rule 18). `.best_effort()`, `.all_or_nothing(limit: Duration)`
   and `.all_or_nothing_default()` are words of `ChangeRequest`, for every `T`; the last one counts. The
   default is best effort.
2. **Every way of `carry_out` passes it on**: `apply`, the four `add_` methods, `update_component`,
   `remove_component` and `apply_snapshot` (rule 28), through `[step 9a: the mode of apply_definition and of
   restore_snapshot]`. No way drops the word silently. A supplied batch: open 5.
3. **A preview takes the words too** (rule 12: "a preview does all of this and stores nothing"). It gives the
   refusals that the request would get, its `change.mode` is the one asked for, and it opens nothing. `[step
   9a: whether preview_definition takes the mode]`; if it does not, tell `main` before you add it.
4. **`.options(options)` can say it.** The page: "the same choices as one value, for a host that reads them
   from data". `ApplyOptions` gets a field for it; an empty field leaves the word as it is. Its name: open 2.
5. **`ApplyOutcome::revision` is a public field**, and the method goes. Correct every caller in the build.
6. **The default limit of an instance** (rule 52). `instance.changeTimeLimitMs` is a setting like the other
   limits: in `InstanceSettings`, with references, in `RuntimeConfig`, refused when zero, in the generated
   schemas. Omitted, it is 60000. `.all_or_nothing_default()` uses it. Which value after a change: open 3.
7. **`core.withdraw(revision) -> Result<u64>`** calls `[step 9a: Management::withdraw(revision)]` and returns
   the revision that put the change back. After a shutdown it is `ShutDown`.
8. **The two errors.** `DrasiError::ChangeInProgress { open: u64 }`, with the revision of the open change, and
   `DrasiError::NoOpenChange`. `DrasiError::answer` makes them from the two of `ManagementError`, so every
   request, and a withdrawal of another revision or a second one, gets them. The text of each says what the
   host can do, and the texts of `DrasiError`, `apply` and `withdraw` list them.
9. **An open change is Changing** (rule 16; `changing`, `anOpenChangeDoesNotWaitWithoutEnd`). While
   `open_change()` is there, `status().change` is Changing and `settled` waits, also when the graph has
   nothing to do and no update is pending. `idle` waits too: choice 49 says that it waits until the graph is
   Settled (open 6). Read it from what the driver publishes; do not poll.
10. **`settled` says that a change was put back**: `ChangeEnd::PutBack { revision, reason }`, with the
    revision that did it. It comes from the journal, so it is the same after a restart and after later
    changes. It returns when the graph is Settled. Dropped entries: open 4.
11. **`KeptStore::snapshot`** saves no open change. **The text** no longer says that every change is best
    effort: the top of `request.rs`, `apply`, `lib/AGENTS.md`. Without 9b it says that none is applied yet.

## Decided for you
- Best effort is the default; the words, their arguments, the two errors: the page, 3.2.
- "`instance: { retryLimit: 5, changeTimeLimitMs: 60000 }`" (the page, 4.4). The limit "counts from its
  acceptance, by the clock, also while the instance is stopped" (`choices.md`).
- "The words `replace` and `begin_again` stay refused inside an all-or-nothing change, before acceptance and
  with the word named"; "another kind under one name is refused" there (`choices.md`). Step 9a refuses them.
- "`settled` must still give it [the reason] after a restart" (`choices.md`).
- An error of a type's `loses` refuses the request before acceptance (`choices.md`), and opens nothing.
- "A staged build that waits for a part holds its change open" (`choices.md`; rules 33, 59).

## Not in this step
Any change of the logic of the driver, of `lib/src/graph/engine/controller/` or of the stored form. An object
of the program, `.ending_persistence()` and its errors (11). Data that flows during a change (12).
`add_plugins`, `with_graph`, `apply_operations`. A logged graph. Crates out of the build.

## Tests
New file `lib/tests/management/unit_change.rs`, with one `mod` line in `main.rs` (public API, scripted
components, gates, no sleep). **A change that must stay open names a part that is absent**, as in
`active_and_staged.rs` (a secret store `vault` that no entry gives): step 9b applies any other.
**Group 1: passes with step 9a alone.**
- `u5_a_request_says_which_of_the_two_it_is`: the mode in the journal for each word and for none (18).
- `u5_every_kind_of_request_can_be_all_or_nothing`: an addition, an update, a removal, a snapshot (18, 28).
- `u5_a_preview_of_an_all_or_nothing_change_opens_nothing` (12): and it gives the same refusals.
- `u5_another_definition_is_refused_while_a_change_is_open`: `ChangeInProgress` names the open revision; stop
  and start of `email` are taken (53, `aRefusalHasItsCause`).
- `u5_an_open_change_is_changing`: also when it only adds `audit` (16, `anOpenChangeDoesNotWaitWithoutEnd`).
- `u5_a_withdrawal_is_told_to_the_host`: the revision, `PutBack` with `Withdrawn`, the entry that reverses,
  the old definition in the export; a second withdrawal and another revision are `NoOpenChange` (22, 52,
  `putBackRestoresTheConfiguration`).
- `u5_the_time_limit_is_told_to_the_host`: `PutBack` with `TimeLimit`; the test moves the clock (33, 52).
- `u5_the_default_limit_is_the_one_of_the_instance`: `everyOpenChangeHasATimeLimit`.
- `u5_a_new_process_tells_why_a_change_was_put_back`: shutdown, a second instance on the same `KeptStore`:
  `NewInstance` (56, `newInstanceStartsFromItsConfiguration`).
- `u5_a_put_back_is_told_after_later_changes`: the same end when two more revisions are accepted.
- `u5_a_put_back_erases_nothing`: the change removes `email`; no `stop` or `dispose` of it (34).
- `u5_a_refusal_names_its_word`: `replace` and `begin_again`; an error of `loses`; nothing is opened (7, 23).
- `u5_best_effort_puts_nothing_back`: a build fails; one revision (19, `onlyAllOrNothingIsPutBack`).
- In `lib/src/config/tests.rs`, `a_time_limit_is_positive` gets the new limit.
**Group 2: needs step 9b** `[step 9b: apply, end, removals last, the notice of a failure]`.
- `u5_an_applied_change_ends_as_applied` (`anAppliedChangeIsWhole`); also with a Blocked new one (59).
- `u5_a_build_that_fails_puts_the_change_back`: `Failed` names `big-orders` and the cause (20, 33).
- `u5_a_start_that_fails_puts_the_change_back` (55, `aFailureWithTheNewSettingsPutsTheChangeBack`);
  `u5_an_old_object_that_cannot_stop_fails_the_change` (55, last sentence).
- `u5_nothing_reaches_the_graph_meanwhile`: a build at a gate (58, `nothingIsAppliedWhilePreparing`).
- `u5_an_unbuilt_component_gets_its_old_settings` (58, `noObjectHasTheSettingsOfAChangeThatIsPrepared`).
- `u5_a_component_that_failed_before_does_not_fail_the_change` (55, `anEarlierFailureDoesNotFailTheChange`).
- `u5_an_added_component_waits_for_its_change`: Pending with its reason (57, `aNewNodeWaitsForItsChange`).
- `u5_a_removal_is_last` (34, `removalsAreLast`); `u5_a_new_process_finishes_the_removals` (56).
- Of the tests of today, only the callers of `.revision()` change: the default stays best effort.

## Open points for main
1. **Before or after step 9b?** `plan.md`: "Needs steps 9 and 13". (a) Now, group 1 only: a host then has a
   word that always ends in a put-back; (b) after 9b, with both groups; (c) now, and group 2 comes with 9b.
2. **The field of `ApplyOptions`.** The page names none, and `mode` is taken by `ApplyMode`. An older sketch
   (`lib/spec/background/api-design/`) has a `ChangeMode` with an optional limit. Which names?
3. **A definition changes `changeTimeLimitMs` while the instance runs.** (a) The value of the build counts, as
   for the other limits and `core.settings()`; (b) the accepted one counts at once. No source decides.
4. **What `settled` says of an old change.** Today each revision with a later one is `Replaced`. (a) An AoN
   change that was applied and then followed by another: `Applied`, or `Replaced` as today? The page: "a later
   change took its place". (b) A change whose entry the journal has dropped: `Replaced` as today, or an error?
5. **AoN for a supplied batch, a host's own components and "make permanent".** Rule 18 says "each request".
   The model's `accept` takes supplied objects in both modes, and leaves owners out. 9a's brief gives a mode
   to definitions and snapshots only. For `.provide(batch)`: (a) refuse until step 11; (b) pass it on.
6. **`idle` and an open change: confirm.** Choice 49 (`idle` waits until Settled) and the model (an open
   change is Changing) give: it waits. The page speaks only of data. Price: `idle` waits until the limit.
7. **`.all_or_nothing(Duration::ZERO)`, or more than a clock holds.** (a) Refuse, like the setting; (b) put
   back at once.
8. **`add_results_view(..).all_or_nothing(..)`** answers with a `ResultsView`, which has no revision. The page
   is silent. (a) The host reads `status()`; (b) refuse; (c) change the page.
9. **The function of `on_change` after a put-back.** `carry_out` takes it back only at a refusal. After a
   put-back it stays, as today after a removal. (a) Leave it; (b) take it back.
10. **`instance.retryLimit`.** The page has it, and the survey puts it in this step; `plan.md` does not. It is
    NOT in the code, contrary to the task. This draft leaves it out: which step makes it?
11. **Survey against today.** `PutBackReason`, its `Display`, `mode`, `reverses` and `reason` exist now. Its
    test "a component that refuses puts the change back" is a refusal before acceptance now (`choices.md`).
