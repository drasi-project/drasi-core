# Wiring: faults in the controller and the runner that the tutorial stories and the unit-rule tests found

YOUR TREE IS A COPY: `<work>/.overhaul/trees/th/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/th` (new: the
first build takes some minutes). You are the only engineer who changes `lib/src/graph/engine/controller/`,
`lib/src/graph/component_stores.rs` and `graph-runner/` now, with one exception: another engineer takes the
`retire` directive and the freeze out of the controller in another copy (`management/{transitions,intents}`,
`engine/retirement`, `FreezeRecovery`, `ProtectComponents`): keep away from those parts. Others move tests to
the new components in other copies. The primary merges your files afterwards, so your report lists them
(changed, added, deleted); do not reformat lines that you do not change, and do not change `graph-flow/`
(report the exact item if it lacks something).

Read first: root `AGENTS.md`, `lib/AGENTS.md`, `lib/spec/AGENTS.md` (integrity rules);
`lib/spec/rules/computation-graph.md` (P3, P5, P13, S3, G4 to G9, B6, B7, K6, T1, T3, V1) and
`lib/spec/rules/drasilib-as-a-unit.md` (rule 7 and the rules on what needs fixing);
`lib/spec/overhaul/call-sites.md` (the agreed API); `lib/tests/management/stories/` (17 tutorial stories as
tests through the public API, with their helpers in `stories/host.rs`; two of them are ignored with a finding;
`a_failed_delivery_is_in_the_log` is yours); `lib/src/graph/engine/controller/data_flow.rs`, `graph-runner/src/lib.rs` (the controller's list)
and the runner's events.

Each item: first a test through the public API that fails (or the ignored test, with its ignore off), then the
code. The running example: `orders`, `big-orders`, `email`, `audit`.

1. **A component that fails writes no line** (story 11, test `a_failed_delivery_is_in_the_log`, ignored as
   finding 2). After a failure that ends, `core.logs(LogSelector::Component("email"))` has no line, and the log
   of the program has none for a failure or for a retry. The owner's rule: what goes wrong is logged, so that
   an operator finds it. Every failure of a component, every retry that the graph makes, every reader that
   loses its place (with the input, S3 and G9), every reader that the graph calls slow (S7), every start that
   ends an error, and every wait with its cause when it begins (P13) is one line in the log of that component
   and in the log of the program, at a level that fits (a failure that ends is an error; a retry and a slow
   reader are warnings; a wait is information). One place makes these lines, from what the runner reports; do
   not scatter log calls. Tests: each of these six kinds of line is in `core.logs(..)` of the right component
   and of no other.
2. **A start of a reader that lost its place answers that it waits for itself.** `big-orders` is stopped, its
   sender pushes it off, the user starts it. G9: this start ends in Failed with the cause, and a second start
   ends the error. Today the first call answers `Ok(Waiting([..]))` with `big-orders` itself in the list. It
   must say what happened: find on the page of call sites what `start_component` answers and choose the answer
   there that says Failed with the cause; if the page has none, report the forms that you see and build
   nothing new for it.
3. **A reader gets a new object when its producer is added again** (test
   `larger_graphs::d_adding_the_removed_middle_again_brings_every_dependant_back`, ignored as finding 1; write
   a small one of your own first: `big-orders` is removed and added again, `email` reads it). P5 and G6: the
   reader finishes its work, is stopped and is Blocked; when the producer is in the graph again it starts
   again, the SAME object (no `dispose`, no second `initialize`), and the flow restarts it completely (B7),
   by its way of starting. Today `follow` replaces such a reader, because the runner refuses to connect a
   sender to a reader that has run (`ReaderHasRun`). Give the runner what is missing: a reader that has run and
   whose sender is in the graph again is connected, and restarts completely (B6) with its object; test it in
   `graph-runner/tests` against the flow core's own steps for a component that is added again.
   The same case with a bootstrap provider (found by the engineer before you, test not kept): `big-orders`
   starts from `history`, has run, and `history` leaves and comes back. Today `big-orders` and `email` begin
   again, `email` gets a new object and the rows of `history` a second time, and an order that came after the
   first load is gone. K2 and P5: `big-orders` is stopped and Blocked while `history` is away. A provider is
   no sender (it has no OUT port and no reader keeps a place in it), so nothing begins again: when `history`
   is back, `big-orders` starts as the same object and goes on from where it was (G6), and `email` sees
   nothing of it. Also write the test that is missing: `history` leaves at the moment `big-orders` first
   starts (the code falls back to a removal and an addition there). A change of the
   reader's OWN inputs by a new definition stays as it is: the component is asked what it loses, and a new
   object begins again.
4. **The comment of `remove_component` promises a refusal when the component is read.** T3 says that a removal
   is never refused, and the code follows T3. Correct the comment, and look for the same promise in the other
   comments of the public API of `DrasiLib`.
5. **At the last shutdown of an instance with queries on a RocksDB store, the store warns that a session is
   dropped with an open transaction** (stories 7 and 8: the rows were right). Find the cause. If a step of a
   query is cut by the shutdown, the roll back is right and the line should say that in plain words at a lower
   level; if a session is left open by a fault of the shutdown order, repair the order (G4: `stop` returns
   after the drain; a store is closed after the components that use it). Report what you found, with the test
   that shows it.

6. **A running component whose secret store leaves is Failed** (test
   `drasilib_api::a_whole_definition_without_the_secret_store_a_running_component_uses`, ignored as finding 2).
   `email` runs and its settings hold a secret of the store `vault`; a new whole definition has no `vault`.
   Today `email` is Failed with `UpdateRefused` ("resource ... is not realized"), while the answer to the
   change says that it waits. P6: a component that was built with a resource is disposed before the resource
   is released, and waits in Pending; T2 and V1: the finding says what it waits for, and it is the one that
   the answer of `validate`, `preview` and `apply` gave. When the store is declared again, it is built and
   started again (T4). The same for a state store and for an identity provider: test all three.

NOT in this step: the six questions 12 to 17 of section 9 of the page of call sites (they wait for the owner);
transforms at the ports; a stop of the switch during a drain; anything in `lib/src/definition/` (another
engineer repairs the faults of the compiler in a copy of the tree at the same time: a refused cycle, the
references, the need for an identity, a query without an input).

## Rules of the work

- You change no model, property or rule. A test waits for `settled(revision)` or for a state, and none passes
  by trying again or by a fixed sleep.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label lf1-<what> -- <command>`. Keep script files in a folder of your own
  name in the scratch folder. Run only the tests that your change can reach while you work. If a run's wall
  time is more than twice its processor time and no test in it waits on its own limit, tell `main` at once.
- Once at the end: `cargo nextest run --locked -p drasi-lib -p drasi-graph-runner -p drasi-graph-flow --no-fail-fast`
  (read the numbers before you start from one run of the same command),
  `cargo clippy --locked -p drasi-lib -p drasi-graph-runner --all-targets -- -D warnings`,
  `cargo test --locked --doc -p drasi-lib`, `cargo fmt -p drasi-lib -p drasi-graph-runner -- --check`,
  ``python3 lib/spec/overhaul/rule_tests.py`, and the
  conformance record as `lib/spec/AGENTS.md` describes it.
- Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a document for people. `lib/AGENTS.md`:
  correct only a sentence that this step makes untrue.

## Report (final message, at most 20 lines)

For each item: what a user sees now, the test that failed first, the files you changed. Item 3 and item 6:
what you found and your ruling. The summary line of each final run. Say plainly what you could not confirm.

Budget: 180 minutes. After 90 minutes send `main` one line: items done.
