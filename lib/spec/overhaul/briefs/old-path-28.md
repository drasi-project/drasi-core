# Step 28 of the removal: the compiler asks the component type, and matches no claim of the older form

YOUR TREE IS A COPY: `<work>/.overhaul/trees/ty/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tc`.
Your name for messages and labels is `op-28`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-20` removes the code of the older component form from the engine: `lib/src/graph/engine/*` (with
  `controller/`), `lib/src/graph/component/*`. It is the one writer there.
- `tg1` builds the crate `drasi-test-graph`: `components/test-graph/`, `components/scripted/`, `graph-runner/`, and a few
  added lines in `lib/src/builder.rs`, `lib/src/lib_core/api.rs` and the seam to the runner
  (`lib/src/graph/engine/controller/data_flow.rs`: it only adds lines there).
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

The owner wants one way for everything, and "not old dead code left after the updates". The compiler of a
definition still matches claims of the older component form at a connection, at a slot and in a scope, and
makes fingerprints for factories that have none. A component of the contract says all of this itself: its
`ComponentType` gives its ports, its needs and what a change of its settings loses. This step removes the
older matching, so the compiler has one source for what a component is.

Read first: the root `AGENTS.md`; `lib/AGENTS.md`; the survey `<work>/.overhaul/surveys/old-path-removal.md`
(section 1.2: every row whose step is 28; section 4.2, row 28); rules K1 to K5, T1 to T4, D1 to D3, P13 of
`lib/spec/rules/computation-graph.md`; the model `lib/spec/graph_topology.qnt`; `lib/spec/overhaul/choices.md`,
choices 42 to 48; `lib/src/graph/component_type.rs` and `components/contracts/src/contract/` (what a type
says: `unmet_needs`, `loss_of`, its ports and settings).

## What goes (the survey's rows for step 28)

- `definition/compatibility` (about 1,700 of 2,368 lines): the matcher of claims for a connection
  (`relayed_claims`, `broken_relay`, `connection`, `inputs`, `channels`, `subscribers`, `bootstraps`,
  `recovery`, `activation`, `input_message`), and of claims at a slot and in a scope. What stays: which
  store, secret store or identity provider a component has or waits for (`providers`, `scope_of`, `missing`,
  `locate_component`), asked of `ComponentType` (`unmet_needs`).
- `definition/fingerprint`: the fingerprint of a factory that has none. A type says what it loses (`loss_of`).
- `definition/compile/settings` (about 400 lines): `derived_values`, `resolved_views`, `endpoint`, most of
  `settle`: derived settings are for older factories.
- `management/store`: `persistent_configuration_claims`.
- `Wait::WaitForSubscribers` and what reads it: a sender does not depend on its readers (P4).
- The key `feedbackShutdown` of the `instance` section: nothing reads it since the last step. It leaves the
  types, the schema and the export, and a definition that writes it is refused from the one table
  `REMOVED_KEYS` (`components/contracts/src/definition/removed.rs`) with the text "take it out: a graph has
  no cycle, so there is no feedback".
- The older query factory (`components/continuous-models/query/src/config.rs`) still declares `middleware`,
  and a source of the older form still accepts a bootstrap provider: remove both declarations if nothing
  but the older form reads them; else say what reads them.
Also repair: the tests of `drasi-contracts` do not compile alone with `--features schema` (8 errors on
`contract` and `publication`). Find the cause and make `cargo test --locked -p drasi-contracts --features schema
--no-run` pass.

## What stays

- Every refusal and every wait of a rule: K4 and K5 (what a slot requires of its store), T2 (an absent part
  is waited for), D1 to D3. Their tests named after a rule pass unchanged. Where such a test read a claim of
  the older form to set up its case, it is rewritten on a scripted component type, with every assertion kept.
- `ComponentFactory`, the registry and the plans of an update: step 29. The pipes: step 27. Do not delete a
  folder of `lib/src/graph/`: cut the calls into it from the compiler.

## Tests

The survey counts 33 tests whose subject is a claim of the older form at a connection, a pipe or a
recovery, and 3 of the fingerprint. Each is deleted with its line in `lib/spec/overhaul/deleted-tests.tsv`,
under a new header: "The fifteenth group left when the compiler stopped matching claims of the older form
(step 28 of the removal of the older form):", with the causes of the header of the file. Before you delete
a test, check that no rule loses its only test (`python3 lib/spec/overhaul/rule_tests.py` before and after).

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label op-28-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/op-28/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts --tests` and only the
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
  Also at the end, because their settings are generated from the same types: `cargo nextest run --locked -p drasi-plugin-sdk -p drasi-reaction-log -p drasi-continuous-model-query --no-fail-fast`
  and `cargo check --locked --workspace --all-targets`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

What went, by file, in lines. What the compiler now asks of the component type, in one line each. What still reads a claim of the older form, and which step removes it. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 240 minutes.
