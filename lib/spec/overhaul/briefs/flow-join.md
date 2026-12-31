# Flow core: join the repairs with the property checks

YOUR TREE: `<work>/.overhaul/trees/fj/drasi-core` (a copy, no
`.git`; you commit nothing). Work, build and test ONLY there, and write only in the crate `drasi-graph-flow`.
Build with `export CARGO_TARGET_DIR=<work>/.overhaul/targets/flow`.

Two engineers worked on this crate at the same time from one base
(`.overhaul/trees/base-f35/graph-flow`, read only):

- **Repairs** after an independent review (brief `.overhaul/briefs/flow-logged-repairs.md`, review
  `.overhaul/reports/review-flow-logged.md`): `src/{action,graph_flow,lib,log,world}.rs`, tests, new recorded
  runs with wider graphs (`tests/runs/wide_graphs.qnt`, `logged_deep.json`, `graph_flow_logged_removals.json`,
  `graph_flow_logged_wide.json`). One signature changed: `GraphFlow::crash(&mut self, in_graph: &BTreeSet<ComponentId>)`
  (the components that the definition has, LG5), and `Kind::own_joined` got the same set as a last argument.
  `World::released` now trims the buffers of the senders.
- **Property checks** (brief `.overhaul/briefs/flow-properties.md`): new `tests/flow/{view,properties,watch,random_scripts,random_states}.rs`
  and small changes in `tests/flow/{main,actions,logged_run,model_run,joint_run,replay}.rs`. They were written
  against the core BEFORE the repairs (its tree: `.overhaul/trees/p2/drasi-core/graph-flow`, read only).

Your tree has the repairs, with the property checks merged in file by file by the primary. Three files merged
clean, and `tests/flow/model_run.rs` has one conflict. `graph-runner/` in your tree is the current runner of
the main tree: read only, its tests must pass unchanged.

## What to do

1. Resolve the conflict in `tests/flow/model_run.rs` (both sides are right in what they add) and make the crate
   compile: `random_states.rs` calls `own_joined` and `crash` in the old form; its `Runner` has the set of the
   components that are in the graph at hand.
2. The two faults that the property checks found on the old core are repaired now. Remove the `Strict` fields
   `trim` and `crash` and everything that passed over those two cases, and take the `#[ignore]` off the three
   tests of findings 1 and 2: they must pass. The test of finding 3 stays ignored with its reason (it is a
   question about the model, and the owner has it).
3. The new recorded runs of the wider graphs are replayed with every property after every step, like the
   others. The table test of the situations (the repairs' test that fails when a situation is lost from the
   runs) stays.
4. One campaign of the random scripts in a release build, at least five million steps over the four kinds of
   graph, with fixed seeds, and the table of what was reached. The repairs' engineer says that no test has a
   crash while the end of an error is due: say how often the scripts reach it, and add a directed script if
   they do not. If a property fails now, it is a finding about the repaired core: report it with the seed and
   the shortest script, mark the test `#[ignore = "finding <n>: …"]`, and do not repair the core.
5. Prove once more that the checks can fail on the repaired core: take the repair of `World::released` out,
   see a property fail, put it back; the same for the repair of `GraphFlow::crash`.

## Rules

- You change no action of the core (`src/`), except to take a repair out and put it back in step 5. You change
  no model, property or rule and no file in `lib/spec`. The simulator only, never `check.py` or TLC.
- Words that may not be in a Rust name or path: "native", "legacy", "ordinary", "computation", "sink",
  "bootstrapper", "consumer", and no `v1` module.
- Builds: `. "$HOME/.cargo/env"`; `cd` to your tree in every command; zsh does not split unquoted variables. Time
  every run: `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log`
  and `python3 lib/spec/overhaul/timed.py --label fj-<what> -- <command>`. Keep script files in a folder of your
  own name in the scratch folder.
- At the end: `cargo nextest run --locked -p drasi-graph-flow -p drasi-graph-runner --no-fail-fast`,
  `cargo clippy --locked -p drasi-graph-flow -p drasi-graph-runner --all-targets -- -D warnings`,
  `cargo fmt -p drasi-graph-flow -- --check`, `python3 lib/spec/overhaul/rule_tests.py`,
  `cargo tree -p drasi-graph-flow -e normal` (no dependency). The crate's default test run stays under 10 s.

## Report (final message, at most 15 lines)

What you changed for the join. The campaign: steps, and the rarest things reached. Findings, if any. Step 5:
which property caught each. The summary line of each final run. Say plainly what you could not confirm.

Budget: 75 minutes.
