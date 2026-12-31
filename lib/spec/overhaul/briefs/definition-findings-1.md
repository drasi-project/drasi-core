# Repairs of the definition: what waits, what is matched again, what a finding says

YOUR TREE IS A COPY: `<work>/.overhaul/trees/to/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb`.
Your name for messages and labels is `df1`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Three other engineers work in other copies at the same time: one repairs the plumbing in
`lib/src/graph/engine/controller/` (it is the only writer there: you change NOTHING in that folder; it also
changes `lib/src/definition/compile/inputs.rs` for a connection to a port that the producer does not have, and
the tests in `lib/tests/management/rules_plumbing.rs`); one removes the kinds `transactional-middleware` and
`transaction` (`lib/src/graph/continuous_models*`, `lib/src/definition/compile/steps.rs`);
one removes the older query form in one piece (`QueryConfig` and everything under it: `lib/src/config*`,
`lib/src/graph/runtime*`, `lib/src/graph/query*`, `lib/src/queries*`, `lib/src/channels*`, `lib/src/builder*`,
`lib/src/lib_core*`, `lib/src/management.rs`, `lib/src/test_support*`, `lib/tests/queries/*`).
The second ways on `DrasiLib` and its builder are gone already, and `Preview` has a field `normal_form`.
In a file of theirs change only the lines that your repair needs.

## The task

`lib/tests/management/rules_definition.rs` and `rules_findings.rs` hold tests of rules of the design that fail
today. Each is marked `#[ignore = "finding <n>: …"]`. You repair the library toward the rule, and the test
loses its ignore. The rules are on `lib/spec/rules/computation-graph.md` (section 2: K, T, D, V; section 3: W);
the models behind them are `lib/spec/graph_topology.qnt` and `lib/spec/dependency_wait.qnt`. You never change a
model, a property or a rule, and you never weaken a test. Read first: the root `AGENTS.md`, `lib/AGENTS.md`
(the paragraphs on design models, on "Every initialized DrasiLib has a configuration store" and on "Valid
declarations may precede"), `lib/spec/overhaul/choices.md` (search it for T2, D2, V2), and in
`lib/spec/overhaul/call-sites.md` the sections on `preview`, `apply`, `status` and the list of what needs
fixing.

Your items, with the number of the finding in the ignore text:

- **A (finding 8; T1, T2).** A store in memory with `enableArchive: false` is refused when a query needs its
  archive. A part that is present and does not fit is never a fault (T2): the change is accepted, the query
  waits (Pending), and the list of what needs fixing names the query, the slot, the store and what it does
  not provide. Test: `t1_a_store_that_does_not_give_…` in `rules_definition.rs`. The existing test
  `k4_a_store_in_memory_that_keeps_no_archive_is_no_store_for_a_query_over_the_past` asserts the refusal:
  change it to assert the wait and the finding (it keeps every other assertion). When the store's entry is
  changed to keep an archive, the query is built (T4).
- **B (finding 9; T4).** A partial definition (a merge) with only the entry of a store does not match the
  users of that store again. A query that waits for what the store now gives stays Pending; it must be
  built without another request. A query that runs keeps the old store while the export shows the new one:
  that must not happen. Decide the second half by the rule that `lib/AGENTS.md` has today ("A state change of
  a declared store that components of the instance use is refused: a new store under another name is the
  way to change it"): the merge is refused like the whole definition is, with its place; if the whole
  definition is NOT refused today for the same change, tell `main` what it does before you choose. Tests:
  `t4_…_store_alone_is_changed…` (two).
- **C (finding 10; D2).** The finding of a component that needs a store on disk says "the definition names
  none", also when its entry names a store in memory. It must name the store that is bound (the one the
  entry names, or the store in memory that an entry without `stateStore` gets) and what that store must
  provide and does not. Tests: `d2_a_finding_names_the_store_in_memory_…` (two), and
  `k5_t2_a_component_that_needs_a_store_on_disk_and_names_none_waits` if it is ignored for the same text.
- **D (D2, the fields).** A finding has no field that says whether the component cannot be built or cannot
  start, and what a present part lacks is only text. Add both to the type that `status()` and `preview` give
  for a finding. BEFORE you code this, send `main` the type as a host will read it, in at most 12 lines: the
  fields, their types, and the three lines of a host that prints "big-orders cannot be built: the store
  `disk` does not keep an archive". Go on with A, B, C, E while you wait for the answer.
- **E (finding 11; V2).** `preview` and the answer of `apply` leave out the components whose plugin is not
  installed, and the list of what needs fixing has them. One function gives the findings (V2): the three
  answers name the same findings for the same graph. Test: `v2_a_preview_names_the_components_without_their_plugin`.
- **F (seen on the way).** The order of the findings differs between `preview` and `apply` for new
  components (it follows the ids). Give the list one order that does not depend on an id (the name of the
  component, then the part), in all three answers, and take the sorting out of the tests that added it for
  this reason only.

NOT yours (they need the controller, and another engineer takes them next): findings 1, 2, 5 and 12, and
finding 6 (`graph()`), and findings 3 and 4 (repaired in another copy). Leave those tests ignored as they are.

## Rules of the work

- Test first: take the ignore off, see the test fail for the reason in its text, then repair. If a test's
  later assertions (which never ran) ask for something the rule does not say, tell `main` in one line and
  correct the test toward the rule's text, never toward the code.
- A repair that needs a change of the stored form or of the written form: tell `main` first, in two lines.
- No test passes by trying again or by a sleep.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label df1-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/df1/`. While you work run only
  the tests that your change can reach (`--test management rules_`, the compiler's unit tests, the tests of
  the file you changed). If a run's wall time is more than three times its processor time and no test in it
  waits on its own limit, tell `main` at once.
- Never start TLC, `check.py` or `mutants.py`. No file under `lib/spec/` changes. `make check-code-names`
  cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink", "consumer", "computation" in
  identifiers.
- `lib/AGENTS.md`: correct each sentence that your repair makes untrue, in the same change. No other document.
- Once at the end: `cargo nextest run --locked -p drasi-lib --no-fail-fast` (take the numbers before you start
  from one run of the same command; three tests are known to fail now and then at a shutdown right after a
  change, with `StartSuperseded` in the text, and one logs test: they are repaired in another copy, so name
  them and go on), `cargo clippy --locked -p drasi-lib --all-targets -- -D warnings`,
  `cargo fmt -p drasi-lib -- --check`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`; each un-ignored test
  20 times (`--stress-count 20`).
- Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a document for people.

- Unused code: `lib/src/lib.rs` still allows it for the whole crate, so a clean compile proves nothing. Before
  your first change and after your last one run
  `cargo rustc --locked -p drasi-lib --lib --message-format=short -- --force-warn dead_code --force-warn unused_imports --force-warn unused_variables 2>&1 | grep "warning: " | sed -E 's/:[0-9]+:[0-9]+: / /' | sort > <a file in your scratch folder>`
  and compare the two files (`comm -13 before after`): every line that is new is yours to remove. Give both
  counts in the report (the count before is about 297).

## Report (final message, at most 25 lines)

For each item A to F: repaired or not, the cause in one line, the tests that lost their ignore. Each choice
you made that a host can see. Three lists for the merge: changed, added, deleted. The summary line of each
final run. Say plainly what you could not confirm.

Budget: 180 minutes. Send `main` one line after each item.
