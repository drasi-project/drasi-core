# Step 26 of the removal: the observation of the older loops goes

YOUR TREE IS A COPY: `<work>/.overhaul/trees/uf/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/th`.
Your name for messages and labels is `op-26`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-23` deletes the older traits and contexts, the messages between neighbours with readiness, the older recovery and
  the output catalogue: `lib/src/graph/component/*`, `lib/src/graph/control*`, `lib/src/graph/recovery*`,
  `lib/src/graph/output*`, `lib/src/graph/incarnations*`, `lib/src/graph/engine/*` (with `controller/`),
  `lib/src/graph/runtime/inspection*`, `lib/src/management/pruning*`, and three files of the compiler for one kind
  (`lib/src/definition/{compile,schema}.rs`, `components/contracts/src/definition/removed.rs`).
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

The owner wants "outdated duplicate code" and "old dead code" gone and one way for everything. The loops of
the older data path are deleted. Their metrics, spans and queue series are still in the crate, and nothing
on the new data path records one of them: the counts of a component come from `drasi-graph-runner` now
(`DrasiLib::component_metrics` and `progress_metrics`), and `controller/component_log.rs` writes the lines
about a component. This step deletes the observation that only the older loops fed.

Read first: the root `AGENTS.md`; `lib/AGENTS.md` (the lines on logs, telemetry and metrics); the survey
`<work>/.overhaul/surveys/old-path-removal.md` (sections 1.1 and 1.2: every row whose step is 26; 3.1, last
row; 4.2 row 26; question 2 of section 5, which is answered: the counts of the new path are built); the
page `lib/spec/overhaul/call-sites.md` for the methods of `DrasiLib` and its builder that stay.

## Before you delete

Prove that nothing of the public API of today reads the older observation: for each of `component_metrics`,
`progress_metrics`, `status`, `watch`, `logs`, `component`, `graph`, find what it reads. If one of them still
reads a value that only the older loops wrote, stop and tell `main` what it is: do not delete under it.

## What goes

- `lib/src/observability/`: `worker`, `handled_branch`, `query_transaction`, `queues`, `bootstrap`,
  `detail_metrics`, `plugin_telemetry` (whole files, with their tests).
- Cut, as the rows of the survey say: the re-exports in `observability.rs`; `ComponentLogBinding` in
  `component_log`; the two readers without a caller in `event_history`; `init_component_logging`, `max_level`
  and `default_log_level` in `log_runtime`; in `operations` everything but the span around a hook
  (`ObservedOperation` for the six hooks, `OperationFields`); in `telemetry` the options that only the older
  loops read (`queue_edge_info`, `handled_branch_diagnostics`, `operation_filter`,
  `with_plugin_span_collector`, `with_instance_id`, `with_metric_context`, `with_trace_link_limits`,
  `with_context_adapter`), each only if nothing on the new path reads it: check each one.
- `metrics/query_metrics`: `QueryOperationTimer` and the outbox and transaction values; what is left of the
  two types of the older query engine in `lib_core/ops/metrics_ops`.
- In `lib_core.rs` and the builder: the methods that only fed the deleted parts and are not on the page.
- The observations in `lib/src/graph/engine/control.rs` (the output catalogue and the peers in that file are
  `op-23`'s: leave them).
- Every call, field, import and re-export of what you delete, in the code that stays.

## What stays

- The logs of a component (`logs(selector)`, the capture, `ComponentLogRuntime`), the span around each of
  the six hooks, `controller/component_log.rs`, the counts that the runner gives, `watch()`.
- The crate `tests/handled-branch-ownership` tests `drasi-contracts`, not this crate: it stays until the
  plugin boundary is decided. Do not touch `components/contracts/src/**/handled_branch*`.
- The feature `otel-context`: it must still compile
  (`cargo clippy --locked -p drasi-lib --all-targets --features otel-context -- -D warnings` is one of your
  final runs).
- A new line of the unused-code list inside `graph/pipe*`, `graph/recovery*`, `graph/output*`,
  `graph/control*` or `graph/component/*` is NOT yours to remove (other steps delete those folders): put it
  in a file `unreachable-for-others.txt` in your scratch folder. Every other new line is yours.

## What a host loses, for the owner's review

Make a list in your scratch folder (`lost-observation.md`), in plain words: each metric series, each span
and each public option that goes with this step and has NO counterpart on the new data path (name, what it
measured, who would miss it: an operator, a plugin author). And each that has a counterpart, with the name
of the counterpart. The primary brings this list to the owner; do not build a replacement.

## Tests

A test whose subject is only code that this step removes is deleted with its line in
`lib/spec/overhaul/deleted-tests.tsv`. Its header comment goes with the other headers at the top of the file, and its
lines at the END of the file: "The eighteenth group left when the observation of the older loops went (step 26 of the removal of the older form):", with the causes of the header of the file. A test of a rule that used a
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
  `python3 lib/spec/overhaul/timed.py --label op-26-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/op-26/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts --tests` and only the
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
  Also `cargo clippy --locked -p drasi-lib --all-targets --features otel-context -- -D warnings`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

What went, by file, in lines. The public names that went. The count of `lost-observation.md`: how many without a counterpart, how many with one. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 180 minutes.
