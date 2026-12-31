# One way to declare a query: the older query form goes (step 15, second part, and step 16 of the removal)

YOUR TREE IS A COPY: `<work>/.overhaul/trees/tq/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/te`.
Your name for messages and labels is `op-16`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Three other engineers work in other copies at the same time:
- one removes the kinds `transactional-middleware` and `transaction`: `lib/src/graph/continuous_models*`,
  `lib/src/graph/component/transaction.rs`, `lib/src/definition/compile/steps.rs`, `lib/tests/transactions/*`;
- one repairs what a definition waits for and what a finding says: `lib/src/definition/**`,
  `lib/src/management/apply*`, the tests `lib/tests/management/rules_definition.rs` and `rules_findings.rs`;
- one repairs the plumbing: everything under `lib/src/graph/engine/controller/`,
  `lib/src/definition/compile/inputs.rs`, `lib/tests/management/rules_plumbing.rs`.

To keep the merges small: in a file or folder of theirs change only the lines that call something you remove
(do not reformat, reorder or rename there), and name each such file in your report. Change nothing under
`graph-runner/`, `graph-flow/`, `components/contracts/`.

## Why

The owner: "I am so tired of finding functionality that 'depends on how the query is declared' there should
only be one way to declare a query", "the existence of multiple query controls / creation paths", "ensuring
we dont have outdated duplicate code", "`drasi.continuous-model/query` should be the only component created
in the computation graph that processes continuous queries". Everything is a breaking change: no backward
compatibility, no deprecation, no adapter, no alias, no re-export for old callers.

After your work a program declares a query in exactly one way: an entry of a definition (as text, or built
with the entry `Query` of `lib/src/builder/query.rs` and `add_continuous_model` / `apply`), whose kind is
`drasi.continuous-model/query` of the plugin `components/continuous-models/query`. Nothing in `drasi-lib` builds or
runs a query by itself.

Read first: the root `AGENTS.md`; `lib/AGENTS.md`; `lib/spec/overhaul/call-sites.md` (section 3, and the table
of what goes: search for "reconcile_desired_state"); `lib/spec/overhaul/choices.md`, choice 36; and the survey
`<work>/.overhaul/surveys/old-path-removal.md`: section 1 (the
rows marked step 16), section 1.5 ("Places that a deletion must not miss"), section 2 (the rows marked 15 and
16), section 3.1, and the rows of steps 15 and 16 in section 4.2. The first part of step 15 is done: line
numbers of the survey are older than the tree, so search by name.

## Part 1: the rest of the second ways on `DrasiLib` and its builder

- `DrasiLib::graph_control`, `DrasiLib::output_catalogue`, `DrasiLib::reconcile_desired_state` (→ `graph`,
  `components`, `component`, `status`, `apply`).
- `DrasiLibBuilder::with_component_factories`, `with_query_factory`, `with_provider_registry`,
  `with_management_resources` (→ `with_component`, `with_plugins`, `with_component_fn`, `with_definition`).
- `DrasiLibBuilder::with_allow_external_component_ids`, and `test_support::with_predictable_component_ids`
  (nothing calls it today) with the fields under them, if no test and no crate in the build needs them. If
  a test needs one, it is a function of `test_support`, not a method of the builder.
- `test_support::ContinuousModelTestControl`, `TestClock` and `graph.test_clock` in the controller's launch:
  nothing can attach a control any more. The clock of tests is `set_graph_time` of the kit
  (`drasi-scripted-components`).
- NOT yours: `apply_operations` (it stays until the plugin boundary is decided), `export_definition`,
  `definition_schema`, `configuration_changes`, `seed_outcome`, `graph`, `with_plugins`.

## Part 2: the older query form, in one piece

- The written form: `QueryConfig`, `AssignedQueryConfig`, `ResolvedQueryConfig`, `ContinuousModelConfig`,
  `AssignedContinuousModelConfig`, `ContinuousModelEntry`, `ContinuousModelRuntime`, `DrasiLibConfig`,
  `QueryInputConfig`, `QueryResultConfig`, `RecoveryPolicy`, `QueryConfigBuilder`, `Query::with_recovery_policy`
  and the bootstrap timeout of `Query`; `config/{continuous_model, input, recovery}`, the parts of
  `config/schema` and `config/runtime` that only these use. What stays in `config`: names, IDs,
  `QueryLanguage`, the join types that the entry `Query` writes, `RuntimeConfig` as far as something that
  stays reads it.
- The methods: `DrasiLib::{add_continuous_model_config, add_continuous_model_with_handle,
  update_continuous_model_by_name, register_query_factory}`, `create_component` if nothing else calls it, and
  `pipeline` / `PipelineBuilder`.
- The engine under them: `graph/runtime/graph_query`, `graph/runtime/query_assembly`, the query branches of
  `graph/runtime.rs` and `graph/runtime/configuration.rs` (`query_factory`, `add_declared_query`, `update_query`,
  `start_queries`, `bind_query_input_subscriptions`, `query`, `query_instance`, `update_owned_query`, the query
  groups), most of `graph/query` (the survey says what step 22 still needs: keep exactly that, and say what
  you kept), `graph/query/fixture*` (a whole second query host for tests), `test_support/results`
  (`OutputCatalogue`), and the modules `queries`, `query_results`, `channels`.
- `QueryStateStoreResource` moves to `component_stores` if something that stays still uses it; otherwise it
  goes.
- `lib/src/lib.rs`: the re-exports of all of the above.

## How

1. List first, for Part 1 and Part 2, what calls each thing (`lib/src`, `lib/tests`, `lib/benches`,
   `lib/examples`, doc comments, doc tests, `lib/AGENTS.md`). Send `main` one table: item, callers in production
   code, test files, what you will do. Then go on without waiting.
2. A caller in production code goes with the thing, or moves to the one way.
3. A test whose subject is something else (a rule of the plumbing, a read of the API, the life of a
   component) and that only used the older query form to have a query: move it to the one way with every
   assertion it has. For a query it uses the plugin `drasi-continuous-model-query` as the tests in
   `lib/tests/queries/builder_entries.rs` do today, or a scripted component of the kit when the test needs no
   query at all. If the one way cannot show what the test asserts, do not weaken the test: tell `main`.
4. A test whose subject is the older query form itself, or the query engine that was inside `drasi-lib`, is
   deleted with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes; add
   a group header "The tenth group left with the older query form (steps 15 and 16 of the removal of the
   older form):"). Before you delete a test that asserts a behaviour of a query (a join, an aggregate, the
   output after a restart), find the test of `components/continuous-models/query` or of
   `lib/tests/queries/builder_entries.rs` that asserts the same, and name it in the reason. If there is none,
   do not delete the test: move it, or tell `main`.
5. The examples of `call-sites.md` must still compile: `python3 lib/spec/overhaul/page_examples.py --check`.
6. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something you removed, in the same
   change. No other document.

No test passes by trying again or by a fixed sleep. No model, property or rule changes, and no file under
`lib/spec/` except `overhaul/deleted-tests.tsv`.

## Rules of the work

- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label op16-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/op-16/`. While you work use
  `cargo check --locked -p drasi-lib --tests` and the tests of the files you touch. If a run's wall time is more
  than three times its processor time and no test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- Unused code: `lib/src/lib.rs` still allows it for the whole crate, so a clean compile proves nothing. Before
  your first change and after your last one run
  `cargo rustc --locked -p drasi-lib --lib --message-format=short -- --force-warn dead_code --force-warn unused_imports --force-warn unused_variables 2>&1 | grep "warning: " | sed -E 's/:[0-9]+:[0-9]+: / /' | sort > <a file in your scratch folder>`
  and compare the two files (`comm -13 before after`): every line that is new is yours to remove, and what
  only the removed code called goes with it. Give both counts in the report (the count before is about 297).
- Once at the end: `cargo nextest run --locked -p drasi-lib -p drasi-continuous-model-query --no-fail-fast` (take
  the numbers before you start from one run of the same command), `cargo clippy --locked -p drasi-lib
  --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -- --check`, `cargo test --locked --doc -p drasi-lib`,
  `python3 lib/spec/overhaul/rule_tests.py`, `python3 lib/spec/overhaul/page_examples.py --check`,
  `python3 lib/spec/conformance.py`.
- Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a document for people.

## Report (final message, at most 30 lines)

The table of step 1 with what happened to each item (gone, `pub(crate)` and why, kept and why). The public
methods of `DrasiLib` and of its builder, and the public names at the crate root, before and after. Lines of
production code removed. Tests: moved, deleted (each has its tsv line), and any whose assertion you kept by
another way. What of `graph/query` stays and which later step needs it. Each file of another engineer that
you changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in
your scratch folder). The summary line of each final run. Say plainly what you could not confirm.

Budget: 300 minutes. Send `main` one line after Part 1 and one after each large piece of Part 2.
