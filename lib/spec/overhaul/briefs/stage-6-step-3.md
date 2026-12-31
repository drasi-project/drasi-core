# Stage 6, step 3: an open of a stored configuration moves no revision

YOUR TREE IS A COPY: `<work>/.overhaul/trees/uc/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Your name for messages and labels is `s6-3`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-21` deletes the loops, the positions and the older bootstrap: `lib/src/graph/engine/*` (with `controller/`),
  `lib/src/graph/bootstrap*`, `lib/src/graph/query*`, `lib/src/graph/test_clock*`, and their tests.
- `sd1` finds the task of an instance that is still alive after `shutdown` returned: `DataFlow::close` and the `Drop` of
  `Running` in `lib/src/graph/engine/controller/data_flow.rs`, `graph-runner/src/runner.rs` (`ends`), the shutdown of `lib/src/lib_core*`.
- `s6-1` gives the stored record of a change its new fields: `components/contracts/src/configuration_change*`,
  `lib/src/management/{journal,store,memory}.rs`, `lib/src/management/journal/`, `lib/src/management/change*`; in
  `lib/src/management/runtime/driver.rs` it changes only the call of `commit` in `commit_prepared`.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

The model of DrasiLib as a unit (`lib/spec/drasilib_unit.qnt`) says that a new instance starts from its stored
configuration with the stored revision, or one more when it put a change back (property
`newInstanceStartsFromItsConfiguration`, U1), and that only an accepted definition or a put-back gives a new
revision (`onlyAChangeGetsARevision`, U2). The code differs: when a program opens a stored configuration,
`reconcile_active` in `lib/src/management/runtime/driver.rs` can commit twice by itself, each time with a new
request ID, a new revision and a journal entry:
1. the normal form of the stored configuration (`normalize_for_store`), when the stored form is not normal;
2. the result of `Driver::match_with_plugins`, when a component whose plugin was not installed is matched
   with its store and its inputs now that the plugin is back.
A host that reads `status().revision` or the journal after an open then sees a change that nobody asked for.
The primary decided from the model (choice 50 of `lib/spec/overhaul/choices.md`): an open moves no revision.

Read first: the root `AGENTS.md`; `lib/AGENTS.md` (the lines on the configuration change, the driver,
"A component whose plugin is not installed is not compiled again"); `lib/spec/AGENTS.md`;
`lib/spec/rules/drasilib-as-a-unit.md` rules 1 to 17; in `lib/spec/drasilib_unit.qnt` the action `newInstance`
and the two properties above; `<work>/.overhaul/surveys/stage-6.md` section 2.6; choice 50.

## What to build

- At an open the driver computes the form that it USES (normal, and matched with the plugins) and keeps it in
  memory beside the stored one. It writes nothing to the store: no revision, no request ID, no journal entry,
  and no write in place either (the journal must still fold to the stored state: `lib/AGENTS.md`,
  "`apply_change(a, diff(a, b)) == b`").
- The graph is built from the form that is used.
- The next accepted definition is compiled against the form that is used, and "no change" is judged against
  the form that is used: the same definition again after an open is no change and gets no revision.
- The entry of the next accepted definition leads from the STORED form to the new form, so the diff starts at
  the stored form. After that commit the stored form and the used form are one again.
- `export_definition`, `graph()`, `component_entry` and `preview` answer from the form that is used.
- `DrasiLib::status().revision`, `receipt` and the journal show no change after an open.
- A stored configuration that holds a removed key is still refused as today (`management/removed.rs`).
- Out of scope, do not change: `resolve_for_start`, which accepts new values of references at a START (the
  survey, section 5 point 4, names it; the primary has not decided it). Say in the report what it would take.
- The same rule will hold when a plugin arrives while an instance runs (stage 9); build nothing for that.

## Tests

Through the public API of `DrasiLib` only, in a new module `lib/tests/management/opens.rs` (add it to
`lib/tests/management/main.rs`), with the scripted components (`components/scripted/`) and a configuration
store that stays when an instance closes (the store of a program in
`lib/tests/reconciliation/deferred_dependencies.rs` is the base; move what you share to `lib/tests/support`):
- `u1_an_open_moves_no_revision`: a stored form that is not normal; the revision, the journal and the receipt
  are as before the open, and the graph runs.
- `u1_a_plugin_that_is_back_moves_no_revision`: the first program has no plugin for one kind, the second has
  it; the component is built and runs; no new revision and no new journal entry.
- `u2_the_next_definition_stores_the_matched_form`: after such an open one accepted definition gives exactly
  one new revision, and a third program that opens the store builds the same graph with no match left to do.
- `u2_the_same_definition_after_an_open_is_no_change`.
Tests that assert today's extra revision at an open (the tests of findings (10) to (13), `without_plugin`,
`rules_definition.rs`) change to the rule above: say in the report which assertion of which test changed.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-3-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-3/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts --tests` and only the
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

Where the form that is used lives and who reads it, by file. Each assertion of an existing test that changed, and why. What `resolve_for_start` would take. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 180 minutes.
