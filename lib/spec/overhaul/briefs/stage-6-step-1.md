# Stage 6, step 1: the stored record of a change says its mode and what it reverses

YOUR TREE IS A COPY: `<work>/.overhaul/trees/ua/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/th`.
Your name for messages and labels is `s6-1`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-21` deletes the loops, the positions and the older bootstrap: `lib/src/graph/engine/*` (with `controller/`),
  `lib/src/graph/bootstrap*`, `lib/src/graph/query*`, `lib/src/graph/test_clock*`, and their tests.
- `sd1` finds the task of an instance that is still alive after `shutdown` returned: `DataFlow::close` and the `Drop` of
  `Running` in `lib/src/graph/engine/controller/data_flow.rs`, `graph-runner/src/runner.rs` (`ends`), the shutdown of `lib/src/lib_core*`.
- `s6-3` makes an open of a stored configuration move no revision: `reconcile_active` and what it calls in
  `lib/src/management/runtime/{driver,definitions}.rs`, `lib/src/management/seed.rs`, and a new test file
  `lib/tests/management/opens.rs`.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

DrasiLib has to offer a host two ways to change a graph: best effort, and all-or-nothing with a put-back
(unit rules 18 to 23, 34, 52 to 58; model `lib/spec/drasilib_unit.qnt`). Today every change is best effort and
the stored form has no place for the other way. Every later step of this stage reads or writes that form. So
this step gives the stored form its fields and its checks, and NO behaviour: every request still writes
"best effort", and nothing in the running graph changes.

Read first: the root `AGENTS.md`; `lib/AGENTS.md` (the lines on the configuration change, the journal and
the stores); `lib/spec/AGENTS.md`; `lib/spec/rules/drasilib-as-a-unit.md` rules 5, 18 to 23, 34, 52 to 58;
in `lib/spec/drasilib_unit.qnt` the types `Entry`, `Stored` and `Change`, the functions `accept`, `stored` and
`putBack`, the actions `endChange` and `newInstance`, and the properties `journalMatchesTheRevisions`,
`putBackRestoresTheConfiguration` and `newInstanceStartsFromItsConfiguration`; the survey
`<work>/.overhaul/surveys/stage-6.md` (2.1, the row of step 1 in section 3, risk 5); the page
`lib/spec/overhaul/call-sites.md` where it shows `ChangeEnd::PutBack { revision, reason }` and `PutBackReason`.

## The form, as the model has it

```
type Entry  = { revision, request, mode: BestEffort | AllOrNothing, reverses: the revision it reverses, or none }
type Stored = { revision, config, journal, snapshots, open: bool, previous: the configuration before the open change }
```

- `accept` of an all-or-nothing change writes its entry and `open` in ONE write.
- `endChange` (the change is applied) clears `open`. The removals of the change come after it, so a new
  process that finds `open` always puts the change back, and one that finds it cleared finishes the removals
  as it finishes a best-effort change today (rules 34 and 56).
- `putBack` writes a new revision whose entry has `reverses` = the revision of the change, and clears `open`.
  Its mode is best effort. The configuration after it is the one from before the change.

## What to build

1. `drasi_contracts::configuration_change::ConfigurationChange` gets `mode` (a new type `ChangeMode`:
   `BestEffort`, `AllOrNothing`) and `reverses: Option<revision>`. An entry that reverses also keeps WHY:
   `PutBackReason { Failed { component, cause }, TimeLimit, Withdrawn, NewInstance }`, as the page spells it
   (decided by the primary: after a restart `settled` must still give the reason, so it is in the entry; the
   model has no reason and a field beside `reverses` contradicts nothing in it). Give `PutBackReason` a
   `Display`. Both types are public in `drasi-contracts`; `drasi-lib` re-exports them where the page has them.
2. The put-back entry is the inverse of the open entry. There is `ConfigurationOperation::inverse` and
   `management::change::apply_change`. Add the one function that makes the reversing entry of an entry, and
   prove with a test over the existing corpus of the change tests (`management/change/tests`, the corpus
   `diff` module) that for every pair `a`, `b`: `apply_change(b, reversal(diff(a, b))) == a`. Where the inverse
   of a record is not exact, repair the inverse. Planned updates and directives of the reversed entry are not
   copied into the reversing entry: a put-back plans its own (a later step).
3. The stored configuration (`management/store.rs` `CommittedConfiguration`, `management/journal.rs`
   `StoredConfiguration`, the trait of the session) gets the mark of an open change. Preferred form: the store
   keeps only the mark (the revision of the open entry), and the previous configuration is DERIVED from the
   journal with the function of point 2, in the way `pending_updates` is derived today. `lib/AGENTS.md` says
   that every stored fact belongs to exactly one record; a second copy of a whole configuration is against
   that. Give the read as `CommittedConfiguration::open_change() -> Option<OpenChange { revision, previous }>`.
4. The session (`ConfigurationSession`): `commit` takes the mode of the request and, for all-or-nothing, sets
   the mark in the same write as the entry; one new call ends the open change as applied (clears the mark);
   the commit of an entry that reverses the open entry clears the mark in the same write. A commit of any
   other entry while a change is open is refused by the store with a typed error (rule 53; the driver's own
   refusal comes in a later step). An entry with `reverses` is accepted only when it names the open entry.
5. Retention: `StoredConfiguration::retain` never drops the entry of an open change, and never the entry that
   a kept entry reverses while a reader could still need both. Say in the report what you chose for the
   second and why.
6. The memory store (`management/memory.rs`) and every store of the tests implement all of it. The redb store
   (`components/config_stores/`) is out of the build until stage 10: do not edit it, and list in the report
   what it will need.
7. The `drasi.source/configuration-changes` source publishes `mode`, `reverses` and the reason with each
   change (`ConfigurationChange::to_change_set`), so that a reader of the journal sees a put-back.
8. Nothing calls the new session calls but tests. `Driver::commit_prepared` passes best effort. No public
   method of `DrasiLib` changes.

Persisted formats change without a version increment and without migration (root `AGENTS.md`).

## Tests

About ten, beside the tests of the journal, the store and the change. Do NOT name them after rule U5
(`u5_…`): `rule_tests.py` would then count U5 as covered, and the behaviour is not built yet. Name them by
what they say, for example `an_entry_keeps_its_mode_and_what_it_reverses`,
`an_open_change_is_stored_with_its_entry_in_one_write`, `a_reopened_store_still_has_the_open_change`,
`the_reversal_of_an_entry_gives_the_configuration_before_it` (the corpus property),
`the_journal_folds_to_the_stored_state_with_a_put_back`, `retention_keeps_the_entry_of_an_open_change`,
`ending_a_change_clears_the_mark`, `a_second_entry_is_refused_while_a_change_is_open`,
`an_entry_that_reverses_must_name_the_open_entry`, `the_change_source_publishes_mode_and_reverses`.
For a store that stays when an instance closes, use the store of a program in
`lib/tests/reconciliation/deferred_dependencies.rs` as the base.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-1-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-1/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: `lib/src/lib.rs` still allows it for the whole crate, so a clean compile proves nothing. Before
  your first change and after your last one run
  `cargo rustc --locked -p drasi-lib --lib --message-format=short -- --force-warn dead_code --force-warn unused_imports --force-warn unused_variables 2>&1 | grep "warning: " | sed -E 's/:[0-9]+:[0-9]+: / /' | sort > <a file in your scratch folder>`
  and compare the two files (`comm -13 before after`): every line that is new is yours to remove, and what
  only the removed code called goes with it. Give both counts in the report.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-contracts --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-contracts --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -p drasi-contracts -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The form you built: each new type, field and session call with its file. What the redb store will need. What you chose for retention. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 180 minutes.
