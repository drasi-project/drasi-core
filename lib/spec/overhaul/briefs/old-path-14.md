# The two older kinds that ran transforms go (step 14 of the removal)

YOUR TREE IS A COPY: `<work>/.overhaul/trees/tn/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Your name for messages and labels is `op-14`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Three other engineers work in other copies at the same time: one repairs the plumbing (it is the only
writer under `lib/src/graph/engine/controller/`, and it changes `lib/src/definition/compile/inputs.rs`); one repairs
what a definition waits for and what a finding says (`lib/src/definition/**`, `lib/src/management/apply*`);
one removes the older query form in one piece (`QueryConfig` and everything under it: `lib/src/config*`,
`lib/src/graph/runtime*`, `lib/src/graph/query*`, `lib/src/queries*`, `lib/src/channels*`, `lib/src/builder*`,
`lib/src/lib_core*`, `lib/src/management.rs`, `lib/src/test_support*`, `lib/tests/queries/*`).
To keep the merges small: change nothing under `lib/src/graph/engine/controller/`, and in a file of theirs
change only the lines that name what you remove (do not reformat, reorder or rename there). A test file
under `lib/tests/queries/` that only your removal breaks: change only the lines that need it, and name the
file in your report.

## Why, and what is decided

The owner: "ensuring we dont have outdated duplicate code", "making sure we have consistency and not old dead
code left after the updates". Everything is a breaking change: no backward compatibility, no deprecation, no
adapter. `lib/spec/overhaul/choices.md`, choice 40, decides this step: the kinds `transactional-middleware` and
`transaction` (of `FactoryRegistry::standard()`) go, with what only they use. A port has transforms now
(rules C3 and C4, choice 39; `graph-runner/src/transforms.rs`, `lib/tests/management/port_transforms.rs`), and one
step of a component is one transaction (C6). Do not build a successor for the chain of steps in one stored
transaction, and none for what `transactional-middleware` kept on disk: the logged graph is a later stage.

The survey of the removal is
`<work>/.overhaul/surveys/old-path-removal.md`: read its
row of step 14 (section 4.2), question 1 (section 5), the lines of these modules in sections 1.1, 1.2 and 2,
and 1.5 ("Places that a deletion must not miss"). Its counts: 4,491 production lines, 80 tests.

## What goes

- `lib/src/graph/continuous_models.rs` and `lib/src/graph/continuous_models/{middleware, middleware_recovery,
  transaction}.rs`; `lib/src/graph/component/transaction.rs` and its tests; `lib/src/definition/compile/steps.rs`
  and the key `steps` in a `config` (the compiler refuses it as an unknown setting from now on; the export,
  the change and the references lose it too, wherever only these kinds used it).
- Their lines in `lib/src/graph/component/factories.rs`, `lib/src/graph.rs`, `lib/src/graph/engine/specification.rs`,
  `delivery`, the schema of the definition (`components/contracts/src/definition*` and the generated schema
  files, if the key is there), and every private function, type, re-export and error variant that is left
  without a caller. The crate denies unused code: follow the compiler until nothing is left over.
- Find the rest yourself: `grep -rn 'transactional-middleware\|continuous-model/transaction\|TransactionModel\|
  continuous_models::\|component::transaction\|compile::steps' lib components/contracts`. Files that name them
  today, beside the ones above: `lib/src/definition/compile/tests/built_ins.rs`,
  `lib/src/graph/engine/specification/tests.rs`, `lib/src/lib_core/ops/continuous_model_ops/tests.rs`,
  `lib/tests/management/configuration_snapshot.rs`, `lib/tests/reconciliation/resource_observation.rs`,
  `lib/tests/transactions/{middleware, middleware_factory, middleware_recovery, transaction_model}.rs`.
- `drasi-middleware` stays (the runner uses it). If `lib/Cargo.toml` still names it, or another crate, only for
  what you removed, take the line out (`cargo check` with and without `test-support` tells you), and say so.

Not yours: the query plugin's own middleware (`drasi_continuous_model_query`), the time merge (gone already),
`QueryConfig` and the old query form (step 16), anything of the transforms of a port.

## The tests

- A test whose subject is one of the two kinds is deleted, with one line in
  `lib/spec/overhaul/deleted-tests.tsv` (read its header: test, file, cause, rule or step, reason; add a group
  header "The ninth group left with the kinds `transactional-middleware` and `transaction` (step 14 of the
  removal of the older form):" and the cause `kind-is-gone`; in the fourth field the rule whose test covers
  the subject now, such as C3, C4 or C6, or `stage 7` for what the logged graph brings back).
- Before you delete a test, look for a behaviour in it that is not about these kinds (a rule of the
  definition, of the export, of a snapshot, of resources). If the test is the only one for that behaviour,
  keep it and move it to a component that stays: a scripted component of `drasi-scripted-components` with a
  port that has transforms, or the real query. Name each such test in the report.
- A test that only uses one of the kinds as a handy component (`configuration_snapshot.rs`,
  `resource_observation.rs`, the built-ins test) moves to a component that stays, with every assertion.
- No test is weakened, and none passes by trying again or by a sleep.

## Rules of the work

- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label op14-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/op-14/`. While you work use
  `cargo check --locked -p drasi-lib --tests` and the tests of the files you touch. If a run's wall time is
  more than three times its processor time and no test in it waits on its own limit, tell `main` at once.
- Never start TLC, `check.py` or `mutants.py`. No model, property or rule changes, and no file under
  `lib/spec/` except `overhaul/deleted-tests.tsv`. `make check-code-names` cannot run in a copy: no "native",
  "legacy", "ordinary" in code; no "sink", "consumer", "computation" in identifiers.
- `lib/AGENTS.md`, `components/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names what you
  removed (for example the list of the kinds of `FactoryRegistry::standard()`, "`TransactionModel` is only for
  linear transactions", the requirement of `indexedState` for these two models). No other document.
- Once at the end: `cargo nextest run --locked -p drasi-lib -p drasi-contracts --no-fail-fast` (take the
  numbers before you start from one run of the same command), `cargo clippy --locked -p drasi-lib
  -p drasi-contracts --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -p drasi-contracts -- --check`,
  `cargo test --locked --doc -p drasi-lib`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a document for people.

- Unused code: `lib/src/lib.rs` still allows it for the whole crate, so a clean compile proves nothing. Before
  your first change and after your last one run
  `cargo rustc --locked -p drasi-lib --lib --message-format=short -- --force-warn dead_code --force-warn unused_imports --force-warn unused_variables 2>&1 | grep "warning: " | sed -E 's/:[0-9]+:[0-9]+: / /' | sort > <a file in your scratch folder>`
  and compare the two files (`comm -13 before after`): every line that is new is yours to remove. Give both
  counts in the report (the count before is about 297).

## Report (final message, at most 25 lines)

Lines of production code removed, and files deleted. Tests: deleted (each with its tsv line), moved, kept
for another behaviour. What you found that still names the two kinds and could not go, and why. Any
dependency that left a `Cargo.toml`. Three lists for the merge: changed, added, deleted. The summary line of
each final run. Say plainly what you could not confirm.

Budget: 120 minutes. Send `main` one line when the production code compiles without the two kinds.
