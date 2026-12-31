# One way for each thing on `DrasiLib` and its builder (step 15 of the removal, first part)

YOUR TREE IS A COPY: `<work>/.overhaul/trees/tl/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/te`.
Your name for messages and labels is `op-15`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Two other engineers work in other copies at the same time: one repairs faults in
`lib/src/graph/engine/controller/` and takes the ignore off tests in `lib/tests/{lifecycle,reconciliation}/`; one
adds transforms of ports in `graph-runner/`, `components/contracts/` and `lib/src/definition/compile/`. To keep
the merges small: change NOTHING under `lib/src/graph/engine/controller/`, `graph-runner/`, `graph-flow/`,
`components/contracts/` and `lib/src/definition/compile/`, and in a test file change only the lines that call
something you remove (do not reformat, do not reorder, do not rename).

## Why

The owner: "the existence of multiple query controls / creation paths", "there should only be one way to
declare a query", "ensuring we dont have outdated duplicate code". Everything is a breaking change: no
backward compatibility, no deprecation, no adapter, no alias. The agreed API is
`lib/spec/overhaul/call-sites.md`: read its section 3 and the table "what goes" in its section on the public
methods of `DrasiLib` (search for "reconcile_desired_state"). The survey of the removal is
`<work>/.overhaul/surveys/old-path-removal.md`: read its
section 3.1 ("`DrasiLib`, its builder and the crate root"), 1.5 ("Places that a deletion must not miss") and
the row of step 15 in section 4.2. `lib/spec/overhaul/choices.md`, choice 37, has three answers that bind you.

## In this part: what goes now

A. Methods of `DrasiLib` (in `lib/src/lib_core.rs`, `lib/src/lib_core/ops/`, `lib/src/management.rs`,
   `lib/src/graph/instance/ops.rs`), each with the one way that the page names:
   `create_components`, `create_managed_components`, `add_component`, `add_components`, `create_component`
   (→ `apply`, `add_source`, `add_continuous_model`, `add_reaction`); `register_component_factory`,
   `provider_registry` (→ `with_component`, `with_plugins` on the builder); `supply_application_component`
   (→ `with_component_fn`, `on_change`); `remove_component_by_id` (→ `remove_component`);
   `normalize_definition` (→ `preview`); `configuration_is_persistent` (→ `status()`; if `status()` does not
   say whether the configuration is on disk, add what the page says there and tell `main`);
   `pipeline`, `inspect_inventory`, `inspect_graph`, `graph_info` (→ `graph`, `components`, `component`,
   `status`); `telemetry`, `component_logging` (→ set on the builder, `logs`).
B. Methods of `DrasiLibBuilder` that are a second way to say what a definition says (→ `defaults` and
   `instance` of the definition, or `with_definition*`): `with_default_state_store`,
   `with_priority_queue_capacity`, `with_feedback_shutdown`, `with_activation_timeout_ms` and the other
   `with_*_timeout_ms`, `with_components`, `with_component_batch_factory`,
   `with_continuous_model_test_control_by_name` (and `test_support::ContinuousModelTestControl` if nothing else
   uses it). `with_predictable_component_ids` moves to the test support, as choice 37 says.
C. Everything that only these called: private functions, types, re-exports at the crate root, error
   variants with no producer, tests of the removed thing itself.

## NOT in this part (a later step has them; leave them exactly as they are)

`graph_control`, `output_catalogue`, `reconcile_desired_state`, `apply_operations`, `export_definition`,
`definition_schema`, `configuration_changes`, `seed_outcome`, `graph`; on the builder `with_component_factories`,
`with_query_factory`, `with_provider_registry`, `with_management_resources`, `with_allow_external_component_ids`,
`with_plugins`; `QueryConfig`, `QueryConfigBuilder`, `ContinuousModelConfig`, `add_continuous_model_config`,
`add_continuous_model_with_handle`, `update_continuous_model_by_name`, `register_query_factory`, the modules
`channels`, `queries`, `query_results`, `config` (step 16 takes the old query form out in one piece);
`component_graph::ComponentGraph`. If something of A to C cannot go because one of these still calls it, make
it `pub(crate)` (so that it is no longer a way of a host), say so, and go on.

## How

1. For each item of A and B, list its callers first (`lib/src`, `lib/tests`, `lib/benches`, `lib/examples`,
   doc comments, doc tests, `lib/AGENTS.md`). Send `main` the table in one message: item, callers in
   production code, test files, what you will do. Then go on without waiting.
2. A caller in production code moves to the one way, or goes with its own caller.
3. A test that calls a removed method and whose subject is something else moves to the one way, with every
   assertion it has. If the one way cannot show what the test asserts, do not weaken the test: keep the
   assertion through the nearest thing that stays, and name the test in your report.
4. A test whose subject is the removed method itself is deleted, with one line in
   `lib/spec/overhaul/deleted-tests.tsv` (read its header: test, file, cause, rule or step, reason; add a group
   header "The eighth group left with the second ways on `DrasiLib` and its builder (step 15 of the removal of
   the older form):" and the cause `second-way`). A test is not deleted for any other reason.
5. The examples of `call-sites.md` must still compile: `python3 lib/spec/overhaul/page_examples.py --check`.
6. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something you removed, in the same
   change. No other document.

No test passes by trying again or by a fixed sleep. No model, property or rule changes, and no file under
`lib/spec/` except `overhaul/deleted-tests.tsv`.

## Rules of the work

- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label op15-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/op-15/`. While you work use
  `cargo check --locked -p drasi-lib --tests` and the tests of the files you touch. If a run's wall time is more
  than three times its processor time and no test in it waits on its own limit, tell `main` at once.
- `make check-code-names` words: no "native", "legacy", "ordinary" in code; no "sink", "consumer",
  "computation" in identifiers. The crate denies unused code: what is left without a caller goes too.
- Once at the end: `cargo nextest run --locked -p drasi-lib --no-fail-fast` (take the numbers before you start
  from one run of the same command), `cargo clippy --locked -p drasi-lib --all-targets -- -D warnings`,
  `cargo fmt -p drasi-lib -- --check`, `cargo test --locked --doc -p drasi-lib`,
  `python3 lib/spec/overhaul/rule_tests.py`, `python3 lib/spec/overhaul/page_examples.py --check`,
  `python3 lib/spec/conformance.py`.
- Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a document for people.

## Report (final message, at most 25 lines)

The table of step 1 with what happened to each item (gone, `pub(crate)` and why, kept and why). The number of
public methods of `DrasiLib` and of its builder before and after. Lines of production code removed. Tests:
moved, deleted (each has its tsv line), and any whose assertion you had to keep by another way. What of the
"NOT in this part" list is now the only caller of something. Three lists for the merge: changed, added,
deleted. The summary line of each final run. Say plainly what you could not confirm.

Budget: 180 minutes. Send `main` one line after A and one after B.
