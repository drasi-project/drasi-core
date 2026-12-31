# Wiring, slice 3: changes of a running graph

Tree: `<work>/drasi-core` (branch `main-cg`; nothing is committed
and you commit nothing). You are the only writer in the controller and the reconcile code
(`lib/src/graph/engine/`), in `lib/src/management/runtime/update_planning.rs`, and in the tests you add. Another
engineer works in a COPY of the tree on the three ways to start and the settings of the flow; the primary merges
that later. So do not touch: `lib/src/graph/component_type.rs`, `lib/src/graph/component_stores.rs`,
`lib/src/definition/`, `lib/src/status.rs`, `lib/src/lib_core*`, and in `data_flow.rs` the place where the plan of
a component is made. Do not reformat code you do not change.

Read first: root `AGENTS.md`, `lib/AGENTS.md`, `lib/spec/AGENTS.md` (integrity rules);
`lib/spec/rules/computation-graph.md` sections 2, 10 and 11 (K2, T1 to T4, P5, P10, G5, G6, UF1 to UF5, and the
rules of a change as a whole or by best effort); `lib/spec/unit_flow.qnt` and `lib/spec/unit_change.qnt`;
`lib/spec/overhaul/plan.md` stage 5 (slice 3) and `choices.md` choices 13, 26, 27 and 32; the controller's list at
the top of `graph-runner/src/lib.rs` ("Another object", "A removal", "Add"); beside the repositories:
`.overhaul/surveys/controller-wiring.md` sections 3, 5 and 7 (with the difference D4), and
`.overhaul/reports/review-lib-1b.md` findings 3 and 4.

## What this step must reach

Every item: FIRST a test through the public API of DrasiLib that fails today, THEN the code. Scripted components
registered with `with_component`; the running example: a source `orders`, models `big-orders` and `joined`,
reactions `email` and `audit`. Starting data is still refused in this tree, so the tests use `bootstrap: none`,
and they wait until the graph is Settled before they push ONE record that must arrive: a test may not pass by
trying again (`lib/tests/management/settled.rs` shows the form).

1. **A component is added while the graph runs.** `audit` is added to `orders` by a merge: `orders` gets no hook
   and loses no record, `audit` is built and started, and gets every order pushed after the graph is Settled.
2. **A component is removed** (T3, G5, P5). `orders` is removed: `big-orders` finishes what was sent, is stopped
   and is Blocked, with a finding that names `orders`. The connections are not cut before the stop
   (`unbind_retiring` goes, D4). `orders` is added again: `big-orders` starts again and reads it, although the
   new `orders` has a new id (finding 4; P5).
3. **An input comes or goes on a component that stays** (finding 3; choice 13). `joined` reads `left`; `right` is
   added to its inputs: `joined` gets a new object and reads both. An input is taken away while its producer
   stays: `joined` no longer gets its records.
4. **New settings, by what they lose** (G6; the type's `loss_of`). Nothing lost: the running object gets
   `settings_changed` and no other hook, and no record is lost. The object is lost and the data kept: a new
   object goes on from where the old one stopped, with the same numbers. The data is lost (also new settings that
   change the ports, choice 26): the old object gets `dispose` that erases, and the new one begins again.
   Two of these tests use the REAL query with its indexes on disk (`stateStore: disk`, as in
   `lib/tests/management/stores.rs`), because no test joins a store with a new object yet: new settings that
   keep the data give a new object that opens the same store and goes on; and the query fails at a record, a
   person's start gives a new object, and it opens its store again (the store is closed at `dispose`).
   A component that refuses a change of its settings (an error of `settings_changed`): it is Failed with the
   cause, its object is not started again, the rest of the graph goes on, and the way out is another definition
   or a new object (rule 17 of `lib/spec/rules/drasilib-as-a-unit.md`; the page, section on `settings_changed`).
   (An earlier text of this brief said that it runs on with the old settings; that was wrong.)
5. **The guard goes** that refuses a change of a setting of a component with a continuous model downstream
   (`engine/topology.rs`, "state reconstruction does not support resetting downstream ..."). A reader of a
   component that begins again waits under S1 and goes on; it is not refused.
6. **A change as a whole** (UF2 to UF5). A staged object takes no part in the flow before the switch. At the
   switch the component keeps its data or begins again, as it answered. A change that is put back: a component
   that keeps its data goes on, any other begins again once more. A reader that lost its place while a change had
   it stopped is failed as G9 says.
7. **Left by the steps before**: a rename leaves the old name in the runner; after a change gives up its drain,
   the new setting is still applied later; the late binds go (the study says where).

8. **A fault that the step before found and did not repair**: `big-orders` runs and `email` reads it. A change
   makes `big-orders` wait (its `stateStore` now names a store without an archive, and its query needs one).
   Seen: `email` stays Quiesced, the graph stays Changing for ever, and the list of what holds the graph back
   does not name `email`. By P4 and T2 a producer that is not built changes nothing in the state of its readers,
   `big-orders` is Pending with a finding, and the graph becomes Settled. Write the test first (it may be that
   the fault is older than that step), find the cause, repair it.

The whole `drasi-lib` suite has 1,691 tests that pass and 9 skipped before you start. A host waits for
`DrasiLib::settled(revision)` before a push that must arrive (`lib/tests/management/settled.rs`).

What this step makes dead goes in this step (the study expects about 1,300 lines to go). Nothing is left behind
`#[allow(dead_code)]`; temporary code names the slice that removes it.

## Rules of the work

- Model first. You change no model, property or rule, no expectation of a check, no line of
  `lifecycle_differences.tsv`. If the code and a model disagree, find which is wrong and report it with the case.
  If the rules give no answer, do not invent one: report the question with your recommendation.
- No test of a scenario that no host can reach. No adapter, no second way to do one thing.
- If the runner lacks something you need, do not change `graph-runner/`: report the exact item.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s3-<what> -- <command>`. `cargo check -p drasi-lib --tests` takes
  one to three minutes after a change of the library (one thread over a large crate; that is its real cost). If
  a run's wall time is more than twice its processor time and no test in it waits on its own limit, tell `main`
  at once with the line.
- Run only tests your change can reach while you work. Once at the end:
  `cargo nextest run --locked -p drasi-lib --no-fail-fast` (the primary tells you the count before you),
  `cargo clippy --locked -p drasi-lib --all-targets -- -D warnings`, `cargo test --locked --doc -p drasi-lib`,
  `cargo fmt -p drasi-lib -- --check`, `make check-code-names 2>&1 | grep -c "^OK"` (prints 1),
  `python3 lib/spec/overhaul/rule_tests.py`, and the conformance record as `lib/spec/AGENTS.md` describes it.
- Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or any human-targeted document. `lib/AGENTS.md`:
  correct only a sentence that this step makes untrue.

## Report (final message, at most 30 lines)

What a host sees now for each of the seven items, in the words of the running example; findings 3 and 4: the
failing test and the repair; what went (lines) and what is temporary; questions the rules did not answer, with
your recommendation; every file you touched outside your area; the summary line of each final run; timer
warnings. Say plainly what you could not confirm.

Budget: 240 minutes. After 120 minutes send `main` one line: which items are done.
