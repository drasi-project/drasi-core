# Runner: three things that DrasiLib needs and the runner lacks

YOUR TREE IS A COPY: `<work>/.overhaul/trees/m2p/drasi-core`.
Work, build and test ONLY there, and only in the crate `drasi-graph-runner` (`graph-runner/src`,
`graph-runner/tests`). The copy has no `.git`. Build with
`export CARGO_TARGET_DIR=<work>/.overhaul/trees/s5/drasi-core/target`.
Do not edit `graph-flow/` (another engineer's work on it is under review) or `lib/`.

Read first: root `AGENTS.md`, `lib/spec/AGENTS.md` (integrity rules); the controller's list at the top of
`graph-runner/src/lib.rs` (what a caller does, in which order), `src/plan.rs`, `src/runner.rs`, `src/world.rs`;
`graph-flow/src/flow.rs` and `graph_flow.rs` (the flow core that the runner drives; it mirrors `lib/spec/mcg.qnt`
and `lib/spec/graph_flow.qnt`); `lib/spec/rules/computation-graph.md`, the rules B1 to B7, F1 to F3, G3, G4, S8.

Three engineers who wired the runner into DrasiLib each found one thing missing. Each item: a test first that
fails, then the code. The runner stays a mirror of the flow core: it adds no rule of its own.

1. **The start and the sizes of a component that has never run cannot change once a reader of it is
   connected.** The case in DrasiLib: `big-orders` names a bootstrap provider `history` that is not in the graph
   yet, and `email` reads `big-orders`. `big-orders` waits. Later a change adds `history`. DrasiLib must now
   give the runner the plan of `big-orders` with `Start::FromProvider(<id of history>)`, and today it has no
   call for that: removing and adding `big-orders` is refused or loses `email`'s connection. Needed: a call that
   replaces the plan (start, buffers, reorder window, stores) of a component that the runner has and that has
   never run, with its connections kept. Decide by the flow core whether it is one call or falls out of an
   existing one; a component that HAS run is not changed by it (that is a new object, which exists already).
2. **A stop of the switch during a drain is refused.** DrasiLib's `set_flow(name, Flow::Off)` while the
   component drains answers `InvalidState`. The owner's rule: start and stop of the flow can be called at any
   time. `mcg.qnt` allows a stop command while a component drains (`canCommand`); find where the refusal comes
   from. If it is the runner's own (`World::command`), repair it and mirror the flow core. If it comes from the
   flow core's seam because the joined model `graph_flow.qnt` refuses it there, do NOT change the flow core:
   stop this item and report exactly which guard of which model refuses, with the smallest run that shows the
   two models apart.
3. **A rename.** A component keeps its id and gets another name; the runner keeps the old name in its messages
   and events. Add `Runner::renamed(&self, id: &ComponentId, name: impl Into<String>) -> Result<(), RunnerError>`
   (or the form that fits the crate better), valid in any state, with no effect on the flow.

For each item write in the report the exact lines that `drasi-lib` needs to use it (its file is
`lib/src/graph/engine/controller/data_flow.rs`; read it in your tree, but do not edit it: it is older there than
in the main tree).

Add the three calls to the controller's list at the top of `src/lib.rs`, in its words.

## Rules

- You change no model, property or rule. No behaviour changes apart from the three items.
- Words that may not be in a Rust name or path: "native", "legacy", "ordinary", "computation", "sink",
  "bootstrapper", "consumer", and no `v1` module.
- Builds: `. "$HOME/.cargo/env"`; `cd` to your tree in every command; zsh does not split unquoted variables. Time
  every run: `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log`
  and `python3 lib/spec/overhaul/timed.py --label rgap-<what> -- <command>`. Keep your own script files in a
  folder of your own name in the scratch folder: other engineers share it.
- At the end: `cargo nextest run --locked -p drasi-graph-runner -p drasi-graph-flow --no-fail-fast` (405 pass
  before you), `cargo nextest run --locked -p drasi-lib --no-fail-fast` (1,691 pass and 9 skipped before you),
  `cargo clippy --locked -p drasi-graph-runner --all-targets -- -D warnings`,
  `cargo fmt -p drasi-graph-runner -- --check`, `cargo bench -p drasi-graph-runner --no-run`.

## Report (final message, at most 20 lines)

For each item: the call as a caller writes it, the test that failed first, and the lines for `drasi-lib`. For
item 2: where the refusal came from. The summary line of each run. Say plainly what you could not confirm.

Budget: 120 minutes.
