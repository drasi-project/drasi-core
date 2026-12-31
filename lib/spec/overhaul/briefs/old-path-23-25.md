# Steps 23, 24 and 25 of the removal: the older traits, the messages between neighbours, the older recovery and outputs go

YOUR TREE IS A COPY: `<work>/.overhaul/trees/ue/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/te`.
Your name for messages and labels is `op-23`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-26` deletes the observation of the older loops: `lib/src/observability/*`, `lib/src/metrics/*`,
  `lib/src/lib_core/ops/metrics_ops*`, the telemetry and logging methods of `lib/src/lib_core.rs` and the builder, and
  the observations in `lib/src/graph/engine/control.rs`.
- `s6-7` changes the loop of the driver so that it serves requests while it carries out a change:
  `lib/src/management/runtime/{driver,handle}.rs`, `lib/src/management/runtime.rs`, and a new test module
  `lib/tests/management/during_a_change.rs`.
- `sd1` joins the task of an instance that was still alive after `shutdown` returned:
  `lib/src/graph/engine/controller/data_flow.rs` (`DataFlow::close`, the `Drop` of `Running`), `graph-runner/src/runner.rs`
  (`ends`), and the bench `lib/benches/core_resource_soak*`.
- `st1` makes the tests of the tutorial stories exact: `lib/tests/management/stories/*`, `lib/tests/fixtures/stories/*`.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

The owner wants "outdated duplicate code" and "old dead code" gone and one way for everything. No code of
the older component form runs any more, and the loops, the positions and the older bootstrap are deleted
(steps 20 to 22). What is left of the older data path has no caller but its own unit tests. This brief
deletes the next three parts. It changes no behavior, with the two exceptions named below.

Read first: the root `AGENTS.md`; `lib/AGENTS.md`; the survey `<work>/.overhaul/surveys/old-path-removal.md`
(sections 1.1 and 1.2: every row whose step is 23, 24 or 25; 1.4; 1.5 "Places that a deletion must not
miss"; section 2 for the tests; 4.2 rows 23 to 25; question 4 and question 8 of section 5, which are
answered below); the list `<work>/.overhaul/scratch/op-21/unreachable-for-23.txt` (what the last step left
without a caller: three lines of the compiler, and names from a text scan that can be wrong).

## First, one small repair (half an hour)

The last step deleted the source for scheduled work of the older query. The compiler still refuses its kind
`drasi.source/query-scheduled` as "internal" with a text that says DrasiLib generates it, which is no longer
true (`lib/src/definition/compile.rs` `INTERNAL_KINDS`, used in `lib/src/definition/schema.rs`). Delayed work
is part of the query component now. Move the kind to the one table of removed keys and kinds
(`drasi_contracts::definition::REMOVED_KEYS`, `KeyPlace::Kind`) with a text that says what to write now
(nothing: take the entry out, the query component does its delayed work itself), delete `INTERNAL_KINDS`,
and make the two tests that name the kind (`definition/compile/tests/{generated,refusals}.rs`) assert the
refusal with the new text. If the schema of the written form is generated from the table, regenerate it
(`DRASI_UPDATE_SCHEMAS=1 cargo test --locked -p drasi-contracts --features schema -- schema_matches`).

## What goes

Do the three steps in this order, and make the crate compile and its tests pass after each.

Step 23, the older traits and contexts:
- `lib/src/graph/component/contract*` (the older role traits and what they return), the contexts of the
  older traits in `graph/component/hooks` (stay: `LifecycleError`, `FailureKind`, `failure_kind`,
  `DisposeReason`, `CancellationToken`, and the `StopMode` of the contract), `Backend::Admission` and the
  mutations of a step in `graph/component/state` (`ComponentState` stays for the owner record of `pruning`),
  the parts of `graph/component/lifecycle` that the survey gives to step 23.
- `graph/component/owned_state` and the external state in `management/pruning` (decided: the list of data
  that a kind keeps outside a store, and the start that deletes what has no owner, go; the outside system is
  the component's job and `dispose` with erase is the one hook for it). The pruning of what a STORE keeps for
  a component that is gone stays as it is.
- The schema capture of older objects in `graph/runtime/inspection`, and the older trait by which a source
  reported a schema. Exception 1 (decided): `DrasiLib::component_schema(name)` stays on the API, and from now
  on it answers with the schema that the OUT ports of that component declare, the same that `graph()` gives.
  If its return type is a type of the older traits, give it the type that `graph()` uses for a port's schema,
  and say in the report what the signature is before and after. Add one test of it through the public API
  beside the tests of `graph()`.

Step 24, the messages between neighbours and readiness:
- `lib/src/graph/control*`; readiness and a producer that waits for a reader in `graph/engine/controller/`
  (`additions`, `completion`, `dependencies` (`required_for_binding`, `binding_waits`, `release_unheld`),
  `graph_control`, `handle_requests`, `start`), as the rows of the survey say. No producer waits for a reader
  (rule P4).

Step 25, the older recovery and the outputs:
- `lib/src/graph/recovery*`, `lib/src/graph/output*`, `lib/src/graph/incarnations*`; the output catalogue and
  the peers in `graph/engine/control.rs` (the OBSERVATIONS there are `op-26`'s: leave them);
  `controller/retire` (pipes and output handles), the QoS subscriptions and output handles in
  `controller/reconcile/commit`, the finding of a claim that does not match in `management/findings`, the
  parts of `graph/engine/snapshot` that the survey gives to step 25.
- Exception 2: `DrasiLib::output_catalogue`, if it is still there, is not on the agreed page
  (`lib/spec/overhaul/call-sites.md`) and goes with the catalogue.

Every call, field, import and re-export of what you delete goes with it, in the code that stays and in
`lib.rs`, `test_fixtures` and `lib/tests/support`.

## What stays

- Everything that the new data path uses: `controller/data_flow.rs` (it is `sd1`'s now: change there only
  what a deletion forces), `graph/component_stores.rs`, `graph/component_type.rs`, `update_plan`, the six
  hooks, the registry, the reconciliation.
- The folders of the later steps: `observability/*` and `metrics/*` (step 26, `op-26` works there now),
  `graph/pipe*` and `DesiredPipe` (27), `ComponentFactory`, `ConstructionContext`, the assessment and the plans
  of an update, `controller/compatibility` (29). Cut the calls into what you delete from them. A new line of
  the unused-code list inside one of those folders is NOT yours to remove: put it in a file
  `unreachable-for-27.txt` in your scratch folder. Every other new line is yours.
- `apply_operations`, `ChangeRequest::provide`, `ComponentConstruction::External`: later stages.
- A public name of `drasi_lib` that only the deleted code gave goes with it. List each in the report.

## Tests

A test whose subject is only code that this step removes is deleted with its line in
`lib/spec/overhaul/deleted-tests.tsv`. Its header comment goes with the other headers at the top of the file, and its
lines at the END of the file: "The seventeenth group left when the older traits, the messages between neighbours, the older recovery and the outputs went (steps 23, 24 and 25 of the removal of the older form):", with the causes of the header of the file. A test of a rule that used a
deleted helper is rewritten on the scripted components (`components/scripted/`,
`lib/src/test_fixtures/scripted.rs`), with every assertion kept. No state change of a component changes:
`conformance.py` must pass with 0 not allowed, and every test named after a rule (`p3_…`, `g6_…`, `u4_…`) passes
unchanged. If a rule-named test reads something that you delete, stop and say so in the report instead of
changing the test.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label op-23-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/op-23/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts --tests` and only the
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

What went, by file or folder, in lines, for each of the three steps and for the first repair. The public names that went. `component_schema` before and after. What is now unreachable for step 27 (the file in your scratch folder, and its count by folder). Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 240 minutes.
