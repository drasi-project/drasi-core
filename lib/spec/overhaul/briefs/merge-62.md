# Merge 62: the runner half of stage 6 step 6c meets stage 7 step 13

YOUR TREE: `<work>/.overhaul/trees/m62-try/drasi-core` (a copy; no `.git`; you commit nothing).
Work, build and test ONLY there. Target: `export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb2`.
In every shell, before cargo: `. "$HOME/.cargo/env"` and
`export CARGO_BUILD_JOBS=6 NEXTEST_TEST_THREADS=6 CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`.
Your name is `mg62`. The primary agent is `main` (SendMessage, to: "main").

## What happened

Two engineers worked at the same time, each from the same base (`.overhaul/trees/m58-try/drasi-core`, frozen,
read-only), in `graph-runner/` and `graph-flow/`:
- **`s7-13`** (its copy, read-only: `.overhaul/trees/vp/drasi-core`): a runner of a logged graph begins from
  its store. `Runner::logged(runtime, options, log, graph)` with `WholeGraph`; `Options::log` and
  `RunnerError::LogHasWrites` are gone; `Observed::{Began, Stored, Accepted}` are new; the replay helper of
  `graph-runner/tests/runner/observed.rs` became a struct that replays a memory flow or a logged flow, also
  over crashes, and checks the ids (`ids_are_right`; for a memory run `first_epochs_are_right`: the exact
  epoch; for a logged run that one epoch of a component always has one id epoch).
- **`s6-6cr`** (its copy, read-only: `.overhaul/trees/vq/drasi-core`): the runner exchanges an object together
  with its plan and inputs. `Runner::prepares`, `Runner::built_with`, `Prepared`, `Exchanged`,
  `GraphFlow::change_component` (`graph-flow/src/graph_flow/in_place.rs`), `Observed::ChangedInPlace` with
  its arm in the replay, and the epoch check of the replay now also counts a component that is added after
  another one left (its `Epochs` struct with `sees` and `are_right`).
Your tree is the first one with the second one merged in. Nine files merged by themselves. FIVE have
conflict markers (`<<<<<<< main` is the side of `s7-13`, `>>>>>>> side` is the side of `s6-6cr`):
`graph-runner/src/lib.rs` (3), `graph-runner/src/observed.rs` (1), `graph-runner/src/runner.rs` (1),
`graph-runner/tests/runner/host.rs` (1), `graph-runner/tests/runner/observed.rs` (4).

## Your task

1. Resolve the five files so that BOTH works are whole. Nothing of either side is dropped.
   - Import lists and `pub use` lists: the union of both sides, then only what the compiler needs.
   - The table of the calls in `graph-runner/src/lib.rs`: the row of `Runner::built` must say what is true in
     the merged code (read `World::built`); the rows of `prepares` and `built_with` stay.
   - `graph-runner/tests/runner/observed.rs`: keep the struct of `s7-13`. Give it the arm for
     `Observed::ChangedInPlace` (for a memory flow; a logged flow refuses a change in place, so there it is a
     panic with the action shown, as for `Accepted` in a memory flow). The exact epoch check of a memory run
     must count a component that is added after another one left, as the `Epochs` of `s6-6cr` does: join the
     two checks so that a memory run is held to the exact epoch with that count, and a logged run to what
     `s7-13` checks. Do not weaken either check.
2. Read the nine files that merged by themselves (`graph-flow/src/{flow,graph_flow,world}.rs`,
   `graph-runner/src/error.rs`, `graph-runner/src/{world,world/flow,world/sender_back,world/watched}.rs`,
   `graph-runner/tests/runner/main.rs`) where the two sides are near each other, and repair what the meeting
   broke. Compare with the two copies when in doubt. Expected meeting points: `Runner::new` is the memory
   runner now and `Options` has no `log`, so every test of `s6-6cr` that makes a logged runner (for example
   the refusal `NotInALoggedGraph` in `graph-runner/tests/runner/exchange.rs` and the test in
   `graph-flow/tests/flow/logged_changes.rs`) must use the new way; a runner made by `Runner::logged` must
   refuse `prepares` and `built_with`; `World::loses_its_object` and the fields that `s6-6cr` added to `Node`.
3. Make it compile and pass, in this order (time each with
   `python3 lib/spec/overhaul/timed.py --label mg62-<kind> -- <command>` after
   `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log`):
   `cargo check --locked -p drasi-graph-flow -p drasi-graph-runner --tests`,
   `cargo nextest run --locked -p drasi-graph-runner -p drasi-graph-flow -p drasi-scripted-components --no-fail-fast`,
   `cargo clippy --locked -p drasi-graph-runner -p drasi-graph-flow -p drasi-scripted-components --all-targets -- -D warnings`,
   `cargo fmt -p drasi-graph-runner -p drasi-graph-flow -- --check` (run `cargo fmt` for these two crates first),
   `cargo check --locked --workspace --tests`,
   `RUSTDOCFLAGS='-D warnings' cargo doc --locked --no-deps -p drasi-graph-runner -p drasi-graph-flow`,
   and the tests of both steps 20 times:
   `cargo nextest run --locked -p drasi-graph-runner -p drasi-graph-flow -E 'test(/exchange/) | test(/in_place/) | test(/begins_from_store/) | test(/logged_begins/)' --stress-count 20`.

## Rules

- Change only what the meeting of the two works forces. No new behaviour, no clean-up, no renaming.
- Never weaken or delete a test. A test of one side that cannot hold in the merged code is NOT changed by
  you: tell `main` the test, the two rules that meet, and the smallest case.
- A test that fails only sometimes is a fault to find, never run again until it passes.
- No `allow` for unused code; no change under `lib/`; no change of a model, a property or a rules page.
- You commit nothing, push nothing, install nothing, never run `sudo`, never start TLC, `check.py` or
  `mutants.py`. The shell is zsh: `cd` into your tree in every command and quote globs.
- If a run's wall time is more than three times its processor time and no test in it waits on its own
  limit, tell `main` at once.

## Report (at most 40 lines)

For each of the five files: how you resolved it, in one or two lines. Each repair in a file that merged by
itself, with the reason. How the two epoch checks are joined. The summary line of each run of task 3. What
you could not confirm. Report only results you produced.
