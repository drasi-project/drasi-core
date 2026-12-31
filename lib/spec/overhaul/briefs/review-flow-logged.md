# Review: the logged graph in the flow core

You review; you do not repair. Your copy of the tree (yours alone, frozen for this review):
`<work>/.overhaul/review/flow-logged/drasi-core`. You may build
and run tests there, and add scratch tests there to prove a finding (build with
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/flow`). Write
nowhere else, except your report:
`<work>/.overhaul/reports/review-flow-logged.md`.

## What was built

The crate `drasi-graph-flow` (`graph-flow/`) is the flow of data of the Computation Graph as the design models
have it: no clock, no tasks, no input or output. It had the memory graph (`lib/spec/mcg.qnt`). One engineer has
just added the logged graph (`lib/spec/lcg.qnt`, and at the seam to the states `lib/spec/graph_flow_logged.qnt`)
in a short time: `src/log.rs` and `src/stored.rs` are new, `flow.rs`, `graph_flow.rs`, `world.rs`, `action.rs`
changed, and the tests `tests/flow/logged*.rs` with 16 new recorded runs in `tests/runs/` are new. The state
before that work is in `<work>/.overhaul/trees/base-m2/drasi-core/graph-flow`
(read only; use `diff -ru` to see the change).

The rules it must keep are in `lib/spec/rules/computation-graph.md`: M1, L1 to L6, A14 to A16, LG1 to LG6. The
model is the specification; the rules page says the same in plain words.

## What to find

Read the model first, then the code, then the tests. Judge for yourself; nobody's conclusion is given to you.

1. **Does the core do what `lcg.qnt` says?** For each action of the model: is there one function, does it take
   the same inputs, does it refuse exactly when the model's guard is false, and is the state after it the
   model's? Look hardest where a mistake loses or doubles data: what is on the line of writes for a step (state,
   positions and what was sent, whole), the order of writes, how far the store may be behind, the two edges (a
   source's "accepted", what a reaction may be given), a push or a reduce that would drop a record that the
   store does not have, and a crash (never half a step; no new epoch; a record made again has the id of the lost
   one; an unfinished load begins again).
2. **Is the replay real evidence?** Does the test compare the whole state after every step, or only a part? Are
   the recorded runs made by the model's simulator from `lcg.qnt` and `graph_flow_logged.qnt` as they are in
   this tree (make two or three again with `quint run` and a new seed, and replay them)? Which actions and which
   guards do the recorded runs never reach? The engineer says that for one graph half of the runs use only a
   part of the model's steps: is anything left unproved by that?
3. **Can a test pass while the code is wrong?** Put a small fault of your own into the core, one at a time, at
   five or more places that matter (for example: store a step without its positions; let a reaction read a
   record the store does not have; after a crash keep one thing that was not stored), and see whether a test
   fails. Take each fault out again.
4. **Is anything copied?** The memory graph and the logged graph must be one set of actions. Is there a function
   that exists twice, or a branch on "which graph" inside an action that the model does not have?
5. **The memory graph is unchanged**: the public API that `drasi-graph-runner` uses, and its behaviour (its
   recorded runs replay as before).
6. **What the engineer decided alone.** Its eight open questions are below. For each: does the model or the
   rules page in fact answer it, and is what the code does now safe until the owner answers?
   (1) Graph Time after a crash: the model keeps the time in memory. (2) `accepted` survives the model's crash.
   (3) `born` is on neither the store nor the line. (4) A store that fails: every action is refused with
   `StoreFailed` until `crash`. (5) An object exchanged in one step in a logged graph is refused. (6) Adding or
   removing components or connections in a logged graph is not offered. (7) `resize` with the states is in no
   joined model. (8) When the line is full in the middle of `changed`, the whole graph waits.
7. **Cost.** A write is "the difference of the stored state since the last logged step", found by comparing all
   components, ports and connections, and a write clones the payload. What does one step cost in a graph of 100
   components? Say it with a number from a small measurement if you can.

Use the simulator only (`quint run`); never `check.py` or TLC. `. "$HOME/.cargo/env"` before cargo; `cd` in every
command; zsh does not split unquoted variables.

## Report

In the report file: the findings, the worst first. Each: what is wrong, where (file and function), the rule or
the line of the model, the smallest case that shows it (a test you ran, with its result), and how bad it is
(loses or doubles data / breaks a rule / wrong / weak test / note). Then what you checked and found right, and
what you could not check. Your final message: at most 15 lines, the count of findings by how bad, and the three
worst in one line each.

Budget: 90 minutes.
