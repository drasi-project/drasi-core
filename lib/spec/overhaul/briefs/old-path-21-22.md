# Steps 21 and 22 of the removal: the loops, the positions and the older bootstrap go

YOUR TREE IS A COPY: `<work>/.overhaul/trees/tz/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/te`.
Your name for messages and labels is `op-21`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-28` takes the claims and fingerprints of the older form out of the compiler: `lib/src/definition/*`,
  `lib/src/management/*` (the compiler, `store` for `persistent_configuration_claims`, `runtime/*`), `components/contracts/src/definition/*`.
- `s6-1` gives the stored record of a change its new fields: `components/contracts/src/configuration_change*`,
  `lib/src/management/{journal,store,memory}.rs`, `lib/src/management/journal/`, `lib/src/management/change*`.
- `sd1` finds the task of an instance that is still alive after `shutdown` returned: `DataFlow::close` and the `Drop` of
  `Running` in `lib/src/graph/engine/controller/data_flow.rs`, `graph-runner/src/runner.rs` (`ends`), the shutdown of `lib/src/lib_core*`.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

The owner wants "outdated duplicate code" and "old dead code" gone and one way for everything. Since the last
step no code of the older component form runs: `drasi-lib` moves data only through `drasi-graph-runner`
(`lib/src/graph/engine/controller/data_flow.rs`). What is left of the older data path has no caller but its
own unit tests. This step deletes the first two parts of it. It changes no behaviour.

Read first: the root `AGENTS.md`; `lib/AGENTS.md`; the survey `<work>/.overhaul/surveys/old-path-removal.md`
(sections 1.1 and 1.2: every row whose step is 21 or 22; 1.4; 1.5 "Places that a deletion must not miss";
section 2 for the tests; 4.2 rows 21 and 22); the list `<work>/.overhaul/scratch/op-20/unreachable-for-21.txt`
(what the last step left without a caller, by file).

## What goes

Step 21, the loops and the positions:
- `lib/src/graph/engine/`: `edge_delivery`, `emissions`, `processing`, `flow`, `state_lane`, `reaction_batching`,
  `reaction_delivery` (every `reaction_*`), `input_progress`, `port_progress`, `recovery`, with their test files.
- Every call, field, import and re-export of them in the code that stays (`engine.rs`, `controller/*`,
  `graph/runtime*`, `test_fixtures`, `lib.rs`), and what only they called.

Step 22, the older bootstrap and what is left of the older query:
- `lib/src/graph/bootstrap*` (all of it), what is left of `lib/src/graph/query*`, `lib/src/graph/test_clock*`.
- Their tests, their helpers in `lib/src/test_fixtures` and `lib/tests/support`, and every re-export of them.

Do step 21 first and make the crate compile and its tests pass; then step 22. A cut in one file is one
change: do not leave a half-cut function behind.

## What stays

- Everything that the new data path uses: `controller/data_flow.rs`, `graph/component_stores.rs`,
  `graph/component_type.rs`, `update_plan`, the six hooks, the registry, the reconciliation.
- The FOLDERS of the later steps are not deleted here: the older traits and contexts, the schema capture and
  `component/owned_state` (step 23), `graph/control`, readiness (24), `graph/recovery*`, `graph/output*`,
  `incarnations` (25), `observability/*` and `metrics/query_metrics` (26), `graph/pipe*` and `DesiredPipe`
  (27), `ComponentFactory` and the plans of an update (29). Cut the calls into what you delete from them. For
  the unused-code list this means: a new line inside one of those folders is NOT yours to remove; put it in a
  file `unreachable-for-23.txt` in your scratch folder (the input of the next step). Every other new line is
  yours.
- `apply_operations`, `ChangeRequest::provide`, `ComponentConstruction::External`: later stages.
- No state change of a component changes. `conformance.py` must pass with 0 not allowed, and every test named
  after a rule (`p3_…`, `g6_…`, `u4_…`) passes unchanged. If a rule-named test reads something that you
  delete, stop and say so in the report instead of changing the test.
- The public surface: a public name of `drasi_lib` that only the deleted code gave goes with it. List each
  such name in the report.

## Tests

A test whose subject is only code that this step removes is deleted with its line in
`lib/spec/overhaul/deleted-tests.tsv`, under a new header at the end of the file: "The sixteenth group left
when the loops, the positions and the older bootstrap went (steps 21 and 22 of the removal of the older
form):", with the causes of the header of the file. (`op-28` adds a fifteenth group in its copy; do not
write one.) A test of a rule that used a deleted helper is rewritten on the scripted components
(`components/scripted/`, `lib/src/test_fixtures/scripted.rs`), with every assertion kept.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label op-21-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/op-21/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts --tests` and only the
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

What went, by file or folder, in lines, for step 21 and for step 22. The public names that went. What is now unreachable for step 23 (the file in your scratch folder, and its count by folder). Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 200 minutes.
