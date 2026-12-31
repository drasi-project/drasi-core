# Repairs of the plumbing: a connection that does not fit, requests while a component waits, the graph's own retry of a stop

YOUR TREE IS A COPY: `<work>/.overhaul/trees/tp/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/th`.
Your name for messages and labels is `lf4`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

You are the only engineer who writes under `lib/src/graph/engine/controller/` now. Three others work in other
copies at the same time: one removes the kinds `transactional-middleware` and `transaction`
(`lib/src/graph/continuous_models*`, `lib/src/definition/compile/steps.rs`); one repairs the findings of the
definition (`lib/src/definition/**` for what waits and what a finding says, `lib/src/management/apply*`, the
type of a finding, and the tests of findings 8 to 11 in `lib/tests/management/rules_definition.rs` and
`rules_findings.rs`);
one removes the older query form in one piece (`QueryConfig` and everything under it: `lib/src/config*`,
`lib/src/graph/runtime*`, `lib/src/graph/query*`, `lib/src/queries*`, `lib/src/channels*`, `lib/src/builder*`,
`lib/src/lib_core*`, `lib/src/management.rs`, `lib/src/test_support*`, `lib/tests/queries/*`);
that one may change single lines under `controller/` that call what it removes (the test clock in
`launch.rs`, the query call in `event_loop.rs`). The second ways on `DrasiLib` and its builder are gone
already. In a file of theirs change only the lines that your repair needs, and name each such change in
the report.

## The task

The tests of the rules of the plumbing found faults. Each is a test marked `#[ignore = "finding <n>: …"]` in
`lib/tests/management/rules_plumbing.rs`, `rules_definition.rs` or `rules_findings.rs`. You take the ignore off, see
the test fail for the reason in its text, find the cause, and repair the library toward the rule and the
accepted models. You never change a model, a property or a rule, and you never weaken a test.

Read first: the root `AGENTS.md`; `lib/AGENTS.md` (design models; the paragraph on the component contract that
begins "A component type of the component contract"; the long paragraph on the accepted lifecycle model);
on `lib/spec/rules/computation-graph.md` the rules P1 to P14, T1 to T4, W1 to W4; the header and the table of
requests of `lib/spec/component_state.qnt`; `lib/spec/dependency_wait.qnt` (its header); and
`lib/spec/overhaul/choices.md`, choices 38 and 41.

Your items, with the number of the finding in the ignore text:

- **A (finding 1; P7, T1, T2, T4).** A definition whose input names an OUT port that the producer does not
  have is refused, also when only the producer changes (then as "unknown port", without a place). The rule:
  T1 refuses only what the reader's own entry decides (an IN port that its own kind does not have). A port
  of the producer is another part, so the change is accepted, the reader is Blocked (it is built and cannot
  start), its producer is not held back and the producer's other readers get data, and the list of what
  needs fixing names the reader, the connection and the port that the producer does not have. When the
  producer or the reader changes so that they fit, the reader starts without another request (T4). A
  connection whose two ports are of different kinds (graph changes against rows) is the same case: check
  that it behaves the same, and add its test if there is none. Tests: `p7_t4_…` (two),
  `t1_a_producer_can_lose_a_port_that_a_reader_names`. This needs the compiler (`lib/src/definition/compile/inputs.rs`),
  the data flow of the controller (`controller/data_flow.rs`: the runner must not get a connection to a port
  that does not exist) and the findings. Tell `main` your plan for it in at most ten lines before you code
  it, and go on with B meanwhile.
- **B (finding 2; P9).** A start request for a component that is Pending, or that is Blocked and never ran,
  does not answer (the test's limit is five seconds). The rule: a start or a stop for a component that is
  Blocked or not built yet calls no hook; it records whether the component is to run, and the answer comes
  at once. When the missing part comes, the component is built or freed, and it runs if it is to run.
  Tests: `p9_a_start_of_a_blocked_…`, `p9_a_start_of_a_component_that_is_not_built_…`.
- **C (finding 5; P9).** A second stop of a Blocked component is accepted. The table of requests of
  `component_state.qnt` lists a stop there only while the component is to run: the second one is refused
  (`RequestRefused`, with the state, nothing needed). Test: `p9_a_second_stop_…`.
- **D (finding 12; W3, W4, V2).** A finding of one component also holds back its readers when they are
  Pending or stopped by a person; the model holds back only the component that waits (a producer that
  cannot be built is no finding of its reader and blocks nothing, W3). So `preview` and the list of what
  needs fixing differ. Tests: `w4_a_finding_holds_back_only_…`, `v2_w4_…`. `lib/AGENTS.md` says today that the
  code still holds back a start behind a producer that does not run: find out what is left of that, and
  say so before you remove a rule of the order of builds that the old data path still needs.
- **E (P8).** "The graph retries a failed creation, a failure of a started component and a failed stop or
  dispose by itself, up to that number." Today the graph repeats a `dispose` whose failure can pass, and a
  failed `stop` only at a request, a shutdown or a new change (choice 41). Make the graph try a failed `stop`
  again by itself, within the same limit and with the same count as its other retries
  (`ObservedGraph::own_retry_due`), and only a failure that can pass. Test first, named `p8_…`, with the kit:
  the `stop` hook fails twice and then passes, and the component ends Stopped with no request; with a
  failure that cannot pass, and at the limit, it waits for a request and the list of what needs fixing has
  it.
- **F (an unsteady test).** `graph::engine::controller::reconcile::tests::reconciliation_wires_retained_inflight_constructor_multi_thread`
  fails about 2 of 100 runs with "managed initial wiring witness failed: graph revision changed: expected
  GraphRevision(2), actual GraphRevision(3)" (`reconcile/tests.rs`). Find out whether the test reads a revision
  that another task may change (then make the test wait on what it means, with every assertion kept), or
  whether the library commits a revision that it must not. Give the count of 300 runs after it.
- **G (a second unsteady test).** `larger_graphs::e_a_retryable_failed_creation_holds_back_only_its_dependants`
  (`lib/tests/management/larger_graphs.rs`) fails about 3 of 100 runs when the machine is busy (run 100 copies
  at once to see it): another engineer found that it mostly misses a state that lasts about 3 ms. Make the
  test hold the state it wants to see (the kit can hold a hook) and keep every assertion. If the state can
  only be seen by luck through the public API, say so. Give the count of 300 runs after it, with the machine
  busy.

## Rules of the work

- Test first for each item. If the later assertions of a test (which have never run) ask for something
  that the rule does not say, tell `main` in one line and correct the test toward the rule's text, never
  toward the code.
- A repair that needs a change of the stored form, of the written form or of a public type: tell `main`
  first, in two lines.
- No test passes by trying again or by a sleep. No effort on a scenario that no host can reach.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label lf4-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/lf4/`. While you work run only
  the tests that your change can reach. If a run's wall time is more than three times its processor time
  and no test in it waits on its own limit, tell `main` at once.
- `quint` is on the PATH and you may read the models. Never start TLC, `check.py` or `mutants.py`. No file
  under `lib/spec/` changes. `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in
  code; no "sink", "consumer", "computation" in identifiers.
- `lib/AGENTS.md`: correct each sentence that your repair makes untrue, in the same change. No other document.
- Once at the end: `cargo nextest run --locked -p drasi-lib -p drasi-graph-runner --no-fail-fast` (take the
  numbers before you start from one run of the same command), `cargo clippy --locked -p drasi-lib
  -p drasi-graph-runner --all-targets -- -D warnings`, `cargo fmt -p drasi-lib -p drasi-graph-runner -- --check`,
  `python3 lib/spec/overhaul/rule_tests.py`, `python3 lib/spec/overhaul/page_examples.py --check`,
  `python3 lib/spec/conformance.py` (a state change that the model does not allow is a fault of your repair:
  never add a line to `lifecycle_differences.tsv`); each un-ignored or new test 50 times (`--stress-count 50`).
- Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a document for people.

- Unused code: `lib/src/lib.rs` still allows it for the whole crate, so a clean compile proves nothing. Before
  your first change and after your last one run
  `cargo rustc --locked -p drasi-lib --lib --message-format=short -- --force-warn dead_code --force-warn unused_imports --force-warn unused_variables 2>&1 | grep "warning: " | sed -E 's/:[0-9]+:[0-9]+: / /' | sort > <a file in your scratch folder>`
  and compare the two files (`comm -13 before after`): every line that is new is yours to remove. Give both
  counts in the report (the count before is about 297).

## Report (final message, at most 30 lines)

For each item A to G: repaired or not, the cause in one line, the tests that lost their ignore or are new.
Each thing a host sees differently now. Each assertion you changed, and why. Three lists for the merge:
changed (mark the files of another engineer), added, deleted. The summary line of each final run. Say
plainly what you could not confirm.

Budget: 240 minutes. Send `main` one line after each item.
