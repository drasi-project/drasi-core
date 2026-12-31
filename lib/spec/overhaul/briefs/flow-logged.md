# Flow core, step 3.5: the logged graph

YOUR TREE IS A COPY: `<work>/.overhaul/trees/p2/drasi-core`.
Work, build and test ONLY there, and only in the crate `drasi-graph-flow` (`graph-flow/src`, `graph-flow/tests`).
Other engineers work in other trees; the primary copies your crate back. The copy has no `.git`. Build with
`export CARGO_TARGET_DIR=<work>/.overhaul/trees/p2/drasi-core/target-p2`.

Read first, in your tree: root `AGENTS.md` and `lib/spec/AGENTS.md` (the integrity rules); the whole of
`graph-flow/src` (2,950 lines: `world.rs` the state, `flow.rs` the actions of the memory graph, `graph_flow.rs`
the seam to the states of the plumbing, `action.rs` the record of actions) and `graph-flow/tests/flow`
(`actions.rs` the table of actions, `replay.rs` and `model_run.rs` the replay of runs of the model,
`rules.rs` the rule tests, `tests/runs/make_runs.py` how the runs are made); `lib/spec/lcg.qnt` whole and
`lib/spec/graph_flow_logged.qnt`; `lib/spec/rules/computation-graph.md`, the rules M1, L1 to L6, A14 to A16 and
LG1 to LG6; `lib/spec/overhaul/plan.md` stage 3 (the step 3.5 and the gate) and stage 7.

## The goal

The flow core has the memory graph (`mcg.qnt`: 16 actions, 18 example graphs, all replayed). This step gives it
the logged graph as `lcg.qnt` has it, so that stage 7 can put it under the engine:

- the one line of writes: each step of a component goes to the store whole (its state, its positions, what it
  sent), in the order the steps happened (L1); every other change goes through the same line (A14);
- how far the store may be behind, counted in steps, with zero as "every step is stored as it happens" (L2);
- the two edges: a source's push is answered "accepted" only when the store has it, and a reaction is given a
  record, its position and the state of a sender only when the store has every step of that sender (L3, A15);
- a crash: the graph is as the store has it, an earlier moment of the whole graph and never a half; no new
  epoch; a record that is made again has the id of the lost one; a load that was not finished begins again
  (L4, A16);
- a push or a reduce that would drop a record that the store does not have waits for the store (L6);
- at the seam: the flow follows the states through the line of writes (LG1 to LG6).

## How it is built (the plan's rules for the flow core)

- **It mirrors the model.** One function for each action of `lcg.qnt`, with the same name and the same inputs;
  one state that can be compared with the model's world, field by field.
- **No second copy of the memory graph.** The logged graph is the memory core plus the line of writes. An
  action that is the same in both models is one function. If you find that you are copying a function of
  `flow.rs`, stop and find the shape that needs no copy. A component must work in both graphs without knowing
  which it is in.
- **No clock, no tasks, no input or output, no async runtime.** The store is an interface (a trait) with a
  version in memory that a test can crash at a chosen write. Stage 7 gives it a real store.
- **A record is stored once** (the buffer has it, a reader has a position).
- **It records its actions** as the memory core does (`action.rs`), with the values that the model's action takes.
- The public API of the memory core does not change: `drasi-graph-runner` uses it, and must build and pass its
  tests unchanged at the end. What the runner needs for a logged graph is a later step: do not change
  `graph-runner/`.

## The evidence

1. **The table test**: every action of `lcg.qnt` has its function (as `actions.rs` does for `mcg.qnt`).
2. **Replay**: runs of `lcg.qnt` and of `graph_flow_logged.qnt` made by the simulator for every example graph of
   those models (extend `make_runs.py`; `quint` 0.35 is on the PATH; use the simulator only, `quint run`, with
   fixed seeds; do NOT run `check.py` or TLC: other engineers build on this machine). Each run replays on the
   core, and after every step the core's state equals the model's.
3. **Rule tests** for L1 to L6, A14 to A16 and LG1 to LG6, named as the existing rule tests are, so that
   `python3 lib/spec/overhaul/rule_tests.py` counts them. L5 is about a call and has no test here: say so.
4. **A crash at every write**: one test runs a script once for each write of the script, with the crash at that
   write, and checks that the core after the crash equals the core that was fed only what the store had.

Test first where a rule can be shown failing. A test proves one rule and says which in its name.

## Rules of the work

- You change no model, property or rule, and no expectation of a check. If the core cannot mirror an action, or
  the model and the rules page disagree, stop that part and report it with the smallest case. Where the model
  leaves a choice open, do not invent a behaviour: report the question with your recommendation.
- These words may not be in a Rust name or path (a gate that needs git checks them later): "native", "legacy",
  "ordinary", "computation", "sink", "bootstrapper", "consumer", and no `v1` module.
- Builds: `. "$HOME/.cargo/env"`; `cd` to your tree in every command; zsh does not split unquoted variables.
  Time every run: `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log`
  and `python3 lib/spec/overhaul/timed.py --label f35-<what> -- <command>`. The crate builds in seconds and its
  tests run in seconds: if a run's wall time is more than twice its processor time, tell `main` at once.
- At the end: `cargo nextest run --locked -p drasi-graph-flow -p drasi-graph-runner --no-fail-fast` (399 pass
  before you), `cargo clippy --locked -p drasi-graph-flow -p drasi-graph-runner --all-targets -- -D warnings`,
  `cargo fmt -p drasi-graph-flow -- --check`, `python3 lib/spec/overhaul/rule_tests.py`, and
  `cargo tree -p drasi-graph-flow -e normal` (no async runtime in it).
- Do not edit `plan.md`, `choices.md`, `status.md` or any human-targeted document.

## Report (final message, at most 30 lines)

The shape you chose and why it copies nothing; the actions of `lcg.qnt` and their functions (count); the runs
replayed (count, for which graphs); the rules with a test and those without, with the reason; what the runner
will need from the core for a logged graph (a list for the next step); questions the model did not answer, with
your recommendation; the summary line of each final run and the time of the crate's test run; timer warnings.
Say plainly what you could not confirm.

Budget: 240 minutes. After 120 minutes send `main` one line: what is done.
