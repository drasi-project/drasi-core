# Merge 3: bring two finished steps together in the main tree

Tree: `<work>/drasi-core` (branch `main-cg`; nothing is
committed and you commit nothing; do not use `git stash`, `git checkout`, `git restore` or `git reset`). You are
its only writer until you report. Do not touch any tree under `.overhaul/trees/`.

Two engineers worked from one common state ("base") in two trees:
- **"main" = slice 3, changes of a running graph** (the controller and the reconcile code): a component is added
  or removed while the graph runs; a reader that has run and gets or loses an input gets a new object
  (`follow` in `data_flow.rs` and `preview.rs`); a producer that comes back with a new id is read again; new
  settings by what they lose (`loss_of`, one new method in `component_type.rs` and a default in
  `engine/specification.rs`); a refused update is Failed; the late binds are gone; a drain that reaches its limit
  is aborted and the change goes on; a change no longer waits for a start that is confirmed only after it; new
  tests `lib/tests/management/running_changes.rs`. Report: 1,706 tests pass, 9 skipped.
- **"starts" = slice 4, the three ways to start and the settings of the flow**: `bootstrap` (absent = from the
  inputs, `none`, `{ provider: .. }`) becomes `Start` in the plan of a component; `ports.<out>.buffer`,
  `reorderWindowMs` and their defaults; `set_flow`; a reader that was too slow is Failed with `Problem::TooSlow`;
  `FlowView`, `LostPlace`, `lost_inputs`, `Link::failed` in `data_flow.rs`, and `follow`/`follow_graph` there
  carry the start and the sizes in the plan (provider edges are no inputs); warnings of a preview
  (`management/warnings.rs`); the two keys of the spread of a failure are refused; new tests
  `starting_data.rs` and `flow_at_a_component.rs`. Report: 1,713 tests pass, 9 skipped.

The primary has merged file by file with `git merge-file`. Files that only one side changed are in place.
Four files have conflict markers (`<<<<<<< main`, `=======`, `>>>>>>> starts`): `lib/AGENTS.md` (2),
`lib/src/graph/engine/controller/data_flow.rs` (4), `lib/src/graph/engine/controller.rs` (1), `lib/src/graph.rs` (1).
Merged without a conflict, and possibly still not fitting together: `lib/src/graph/component_type.rs`,
`engine/registry.rs`, `engine.rs`, `management/findings.rs`, `management/runtime/driver.rs`,
`lib/tests/management/{failures_and_ends,main,new_data_path}.rs`.

For reference (read only, under `<work>/.overhaul/trees/`):
`base-m2/drasi-core/` (the common state), `m3-main-before/` (the main side of the merged files before the
merge), `s4at4/drasi-core/` (the starts side, whole tree). The briefs: `.overhaul/briefs/lib-slice-3.md` and
`lib-slice-4.md`.

## What to do

1. Resolve every conflict so that BOTH steps keep their behaviour. In `follow` both sides changed the same
   function on purpose: the main side decides WHICH components get a new object when their inputs change, the
   starts side decides WHAT the plan of a component carries (its start and the sizes of its buffers, and that an
   edge to a bootstrap provider is not an input). The result has both. Where the two differ in form only, keep
   the main side's form.
2. Make it compile (`cargo check -p drasi-lib --tests`) and fix what the two sides broke for each other outside
   the marked places. Change nothing else: no clean-up, no reformatting, no new behaviour.
3. Run, in this order, and report each summary line:
   - `cargo nextest run --locked -p drasi-lib --test management running_changes starting_data flow_at_a_component settled failures_and_ends new_data_path real_query stores`
   - `cargo nextest run --locked -p drasi-lib --no-fail-fast` (expect about 1,728 passed and 9 skipped; say
     exactly what you get and explain every test that fails or is missing)
   - `cargo nextest run --locked -p drasi-contracts --all-features --no-fail-fast` (573 on the starts side)
   - `cargo clippy --locked -p drasi-lib -p drasi-contracts --all-targets -- -D warnings`,
     `cargo test --locked --doc -p drasi-lib`, `cargo fmt -p drasi-lib -p drasi-contracts -- --check`,
     `make check-code-names 2>&1 | grep -c "^OK"` (prints 1), `make check-publish-cycles`,
     `python3 lib/spec/overhaul/rule_tests.py`, and the conformance record as `lib/spec/AGENTS.md` describes it.
4. A test that fails after the merge and passed on its own side is a real meeting of the two steps. Two are
   expected, and the rules decide them: (a) the starts side made the default start "from the inputs" (B2), so a
   test of the main side that pushes into a reader with no `bootstrap` key now also gets the present state of
   its inputs: if such a test counts records, give it `bootstrap: none` only if the test is about the changes
   and not about the start, and say which tests; (b) the main side replaces a reader whose inputs change: with
   the starts side that new object starts by its `bootstrap`, so it loads the present state of ALL its inputs
   again (B6, a complete restart): that is right; check that one test shows it, and add one if none does.
   For any other meeting find which behaviour is right by `lib/spec/rules/computation-graph.md` and repair the
   code, not the test. If the rules do not decide it, stop and report the case.
5. One test more, because the starts side could not run it: with the merged code, replace a reader that waits
   for a bootstrap provider that is not in the graph; it must not take 5 s (the main side repaired a wait of
   that kind for another cause). If it still does, report the cause; do not repair it.
6. `lib/AGENTS.md`: keep every true sentence of both sides, once.

Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
`export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
`python3 lib/spec/overhaul/timed.py --label m3-<what> -- <command>`. Use a script file of your own name in the
scratch folder (other engineers share it). Do not edit `plan.md`, `choices.md`, `status.md` or `call-sites.md`.

## Report (final message, at most 25 lines)

Each conflict in one line: what you kept from each side. What you changed outside the marked places. Each test
where the two steps met, with your ruling and the rule. The 5 s case. The summary line of each run. What you
could not confirm.

Budget: 90 minutes.
