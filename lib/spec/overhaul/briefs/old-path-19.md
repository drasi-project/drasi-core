# No way to hand an older object to the graph (the rest of step 10, and step 19, of the removal)

YOUR TREE IS A COPY: `<work>/.overhaul/trees/ts/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/te`.
Your name for messages and labels is `op-19`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-17` takes the keys of the older data path out of the written form: `components/contracts/src/definition*`,
  `lib/src/definition/*`, `lib/src/management/{apply,change,findings,isolation,journal,record,references}.rs`.
- `mx1` gives the new data path its counts: `graph-runner/`, the two metrics methods of `lib/src/lib_core/api.rs`,
  `lib/src/metrics*`, a new test file under `lib/tests/management/`.
- `k1` makes `graph()` name ports, slots and resources: the graph read of `lib/src/lib_core/api*`,
  `lib/src/component_graph*`, `lib/src/graph/inspection*`, `lib/tests/management/rules_definition.rs`.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

The owner: "ensuring we dont have outdated duplicate code", "making sure we have consistency and not old dead
code left after the updates". A component is written against ONE contract, `drasi_contracts::contract`, and
runs on the flow core through `drasi-graph-runner`. The graph still has a second, older component form
(the traits of `lib/src/graph/component`, the five older variants of `NodeObject`) with its own loops, pipes
and positions. This step closes every door through which an older object enters the graph, so that the
next step can delete the code that ran it.

Read first: the root `AGENTS.md`; `lib/AGENTS.md`; `lib/spec/overhaul/choices.md`, choices 14, 36 and 44; and the
survey `<work>/.overhaul/surveys/old-path-removal.md`: sections 1.2 (rows marked step 19 and step 10), 1.5,
2 (the tests, by file), 4.1 (step 10) and 4.2 (steps 19 and 20). Its line numbers are older than the tree:
search by name. Steps 1 to 9 and 11 to 16 are done; of step 10 the new tests of the rules are done
(`lib/tests/management/rules_plumbing.rs`, `rules_findings.rs`, `rules_definition.rs`), the exchange is not.

## What to do, in this order

1. **List first.** Every place of `lib/src` and `lib/tests` that hands an older object to the graph or builds
   one: the role methods of `GraphBuilder` (`source`, `continuous_model`, `reaction`, `service`,
   `bootstrap_provider`, `component`) with `connect`, `input_merge`, `feedback_shutdown`, `require_recovery`,
   `requirements`, `build_components`, `resource_dependency`; the constructors of `ConstructedComponent` for
   an older object; in `graph/engine/addition.rs` `from_specification`, `require_downstream_ready`,
   `with_resource`, `set_control_handler`, `connect`, `add_component`, `component_handle_by_name`,
   `set_subscriptions` and the edge part of `insert`; `graph/component/factories.rs`
   (`FactoryRegistry::standard`); the query members of a merge in `graph/runtime/managed.rs`; every
   `ComponentFactory` of a test that builds an older object. Send `main` ONE table: door, callers in
   production code, test files that use it with the number of tests, what you will do. Then go on without
   waiting.
2. **The tests (the rest of step 10).** For each test that uses such a door, one of three:
   - Its subject is a rule of the page or a race in the controller (`graph/engine/controller/{reconcile/tests,
     tests/*}`, `graph/engine/registry/tests`, and others you find): write it again with components of the
     contract, from the kit `drasi-scripted-components` (see how `lib/tests/management/rules_plumbing.rs` and
     the helpers `scripted::*` of `lib/src/test_fixtures` do it), with every assertion kept. Where a test of the
     new path already asserts the same, delete it with the cause `said-twice` and name that test.
   - Its subject is a part of the older data path that a later step deletes (pipes, port progress, edge
     delivery, emissions, the older bootstrap, recovery, output readers, incarnations): delete it now, with
     its tsv line. The line names the rule and the test of the new path that asserts the rule (in
     `graph-runner/tests`, `graph-flow/tests` or `lib/tests/management`), or the plan stage where the subject
     comes back (stage 7 for what a logged graph keeps on disk).
   - You cannot tell: ask `main` with the test's name and what it asserts.
   Add a group header to the tsv: "The twelfth group left when the graph stopped taking objects of the older
   component form (steps 10 and 19 of the removal of the older form):".
3. **The doors (step 19).** Remove them. `Graph::builder()` and `ComponentAddition` take only what a component
   type of the contract gives. A door that production code of a LATER step still calls (the isolation
   host's `apply_operations` of choice 36, the plugin boundary of stage 9) is not removed: say which and why.
4. **Do NOT do step 20.** The five older variants of `NodeObject`, `run_node`, the older fields of `Instance`
   and `InstanceSlot`, and the loops stay in the code, without a caller. Name in your report what is now
   unreachable, as the list for step 20.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label op-19-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/op-19/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts --tests` and only the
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

The table of step 1 with what happened to each door. Lines of production code removed. What is unreachable now (the list for step 20). Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 360 minutes.
