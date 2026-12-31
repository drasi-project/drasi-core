# Flow core, step 3.6: the properties of the models as checks in Rust

YOUR TREE IS A COPY: `<work>/.overhaul/trees/p2/drasi-core`.
Work, build and test ONLY there, and only in the crate `drasi-graph-flow`. Build with
`export CARGO_TARGET_DIR=<work>/.overhaul/trees/p2/drasi-core/target-p2`.
The copy has no `.git`.

The crate mirrors two design models: `lib/spec/mcg.qnt` (the memory graph) and `lib/spec/lcg.qnt` (the logged
graph, added today: `src/log.rs`, `src/stored.rs`), and at the seam to the states `lib/spec/graph_flow.qnt` and
`graph_flow_logged.qnt`. Recorded runs of the models replay on it (`tests/flow/replay.rs`, `logged_run.rs`).
The logged part is under an independent review right now, and a repair of it may follow. So:

- **You add; you do not change the actions.** New files (for example `tests/flow/properties.rs`,
  `tests/flow/random_scripts.rs`, and `src/properties.rs` if a property must read what is private), their `mod`
  lines, and read-only accessors where a property needs one. Not one line of an action in `flow.rs`,
  `graph_flow.rs`, `log.rs`, `stored.rs` or `world.rs` changes.
- **A property that fails is a finding, not a task.** Do not repair the core. Keep the failing script as a test
  marked `#[ignore = "finding <n>: <one line>"]`, and report it with the seed, the shortest script you can
  reduce it to, and the property, in the words of the rules page.

Read first: root `AGENTS.md`, `lib/spec/AGENTS.md` (integrity rules); the four models (all the `val` properties
and what their comments say they protect); `lib/spec/rules/computation-graph.md` sections 4 to 11; the whole of
`graph-flow/src` and `graph-flow/tests/flow`; `lib/spec/overhaul/plan.md` stage 3 (step 3.6).

## What to build

1. **Each property of the four models that is a statement about ONE state** becomes a function on the core's
   state with the model's name (a property over a whole run, such as "it ends", is not one of these: list those
   and leave them). A table test proves that every such property of each model has its function, as
   `actions.rs` does for the actions; a property that cannot be written on the core's state is listed with the
   reason.
   Two kinds of `val` need care. Some are **witnesses**: statements such as "no step waits for the store" that
   the checks EXPECT to be broken, to show that a state can be reached (`lib/spec/check.py` and its table of
   checks say which `val` is a property and which is a witness). A witness is not a property: use the witnesses
   as the list of states that your random scripts must reach (part 3). Others read a **ghost** value of the
   model (`w.broke`, `notes`), which the model sets when a step breaks a rule: for those, write the check that
   the model's step makes, in the harness that calls the action, and say for each how you did it.
2. **Every recorded run** (59 files in `tests/runs`) is replayed with every property checked after every step.
3. **Random scripts with fixed seeds**: a generator that calls the actions through the public API of `Flow` and
   `GraphFlow`, for the memory graph and for the logged graph (with crashes, a store that is behind, pushes at a
   full buffer, reduces, slow readers, stops, failures, removals, the three ways to start), on the example
   graphs of the models and on a few larger ones (a chain of 6, a diamond, one port with 8 readers, two sources
   into one join). It checks every property after every step. A refused action is not an error: the script
   goes on. Make the generator reach the rare steps on purpose (hold, complete restart, the end of a drain, the
   end of an error, a crash between a push and its store): report for each action and each refusal how often
   the scripts reached it, and add a directed script for what random scripts do not reach.
   Size: the default test run stays under 10 seconds for the crate; a longer campaign (at least a million
   steps) runs once by hand, and its numbers are in the report.
4. **Prove that the checks can fail**: put five small faults of your own into the core, one at a time (in a
   scratch copy of the file, or reverted at once), and show that a property catches each; say which.

## Rules

- You change no model, property or rule. The simulator only (`quint run`), never `check.py` or TLC.
- Words that may not be in a Rust name or path: "native", "legacy", "ordinary", "computation", "sink",
  "bootstrapper", "consumer", and no `v1` module.
- Builds: `. "$HOME/.cargo/env"`; `cd` to your tree in every command; zsh does not split unquoted variables. Time
  every run: `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log`
  and `python3 lib/spec/overhaul/timed.py --label f36-<what> -- <command>`. Keep script files in a folder of your
  own name in the scratch folder.
- At the end: `cargo nextest run --locked -p drasi-graph-flow -p drasi-graph-runner --no-fail-fast` (457 pass
  before you), `cargo clippy --locked -p drasi-graph-flow --all-targets -- -D warnings`,
  `cargo fmt -p drasi-graph-flow -- --check`, `cargo tree -p drasi-graph-flow -e normal` (no dependency; a
  generator needs no crate: a small counter-based random function is enough).

## Report (final message, at most 25 lines)

The properties: how many of each model are functions, which are not and why. The campaign: scripts, steps, the
table of what was reached. The findings, worst first, each with its seed and its shortest script. The five
faults and what caught each. The summary line of each run, and the time of the crate's default test run. Say
plainly what you could not confirm.

Budget: 150 minutes. After 75 minutes send `main` one line: what is done and whether a property has failed.
