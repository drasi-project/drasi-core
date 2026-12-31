# Stage 7, step 17: the scripted store of the kit

YOUR TREE IS A COPY: `<work>/.overhaul/trees/uo/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/core`.
Your name for messages and labels is `s7-17`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-27` deletes the pipes of the older data path in `lib/src` and in `components/contracts/src`.
- `sd1` writes in `graph-runner/src/runner.rs` and `lib/src/graph/engine/controller/data_flow.rs`.
- `s7-3` writes in `graph-flow/`.
- `fq2` writes in `components/state-stores/*`, `core/src/index_cache`, `shared-tests/src/index/*`.
You write in `components/scripted/` only (and one dependency line of its `Cargo.toml`, with `Cargo.lock` if it changes).
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

A logged graph sends every step of every component to ONE store, through one line of writes (rules L1 to L6,
A14 to A16 of `lib/spec/rules/computation-graph.md`). The interface of that store exists now:
`core-types/src/interface/graph_log.rs` (`GraphLogStore`, `GraphLog`, `GraphWrite`, `LogChange`, `LogPart`,
`GraphLogError`), with a store in memory (`drasi_core::in_memory_index::in_memory_graph_log::InMemoryGraphLogStore`)
and one set of tests that every store must pass (`shared_tests::graph_log`). The tests of the logged graph need
a store that a TEST controls: it fails a chosen write, it ends "the process" at a chosen write, it holds a
write so that the test can look at the graph while the store is behind, and it counts. The kit
(`components/scripted/`, `drasi-scripted-components`) has scripts like that for components
(`Script::fail_step`, `hold_step`, `hold`, the type `Gate` in `outcome.rs`) and no store. You build it. No
code of the runner or of `drasi-lib` uses a logged graph yet, so your store is tested against the interface
alone; the test graph gets `.logged()` and `restart()` in a later step.

Read first: the root `AGENTS.md`; `components/AGENTS.md`; `core-types/src/interface/graph_log.rs` (all of its
documentation: it is the contract); `shared-tests/src/graph_log.rs` and `shared-tests/src/graph_log/in_memory.rs`
(the shared cases, how a store is given to them, and the slow store of the tests); `components/scripted/src/{script,
scripts, outcome, lib}.rs`; the survey `<work>/.overhaul/surveys/stage-7.md`, sections 2.2, 2.9 and 3.1.

## The call site (agreed for the page; build exactly these words)

```rust
let disk = graph.script("disk");            // later, through the test graph; today: `Scripts` or the store itself
disk.fail_write(2);                         // the second write from now is not applied, and the store says so
disk.crash_at_write(3);                     // the process ends there: the store does not have write 3
disk.crash_after_write(3);                  // the process ends there: the store HAS write 3, and nobody heard it
let gate = disk.hold_write();               // the next write waits: gate.entered().await, gate.release()
let gate = disk.hold_stored();              // the next answer "stored through n" waits (the store is behind)
assert_eq!(disk.writes(), 5);               // the writes that the store has applied since it was made
```

- "From now" as `fail_step` counts: the n-th write after the call, so that a script is easy to repeat.
- `hold_write` and `hold_stored` give the `Gate` that the kit has; do not make a second gate type.
- A crash: from that write on, every call of every open log of the store never applies anything and answers
  with an error that says "the process has ended" (choose the variant of `GraphLogError` that the contract
  gives for a store that is gone; if none fits, say so in the report, do not add one). The store keeps what
  it had applied. `disk.restart()` (or the word that fits the kit: look at how `Scripts` is shared) ends the
  crash: the owner of every log is forgotten, open sessions are rolled back, and a new `open_log` finds
  exactly the writes that were applied. A test can ask whether the crash happened (`disk.crashed()`).
- The kind of the store in a definition is `test.state-store/scripted` (the page, section 2.2). Declare the
  constant; nothing reads it yet.

## What to build

1. `components/scripted/src/state_store.rs` (new): the scripted store. It WRAPS the store in memory of
   `drasi-core` (a normal dependency of the crate is allowed for that; no second copy of a memory store),
   and it implements `GraphLogStore`/`GraphLog` so that the indexes of a component are the real indexes in
   memory, in a session that only `write` commits. Its script is reached as the scripts of components are.
2. It must pass the WHOLE shared set (`shared_tests::graph_log`), run from a test of this crate
   (`components/scripted/tests/scripted/`; `shared-tests` as a dev-dependency, as the stores do it).
3. Tests of the words, named after what they show (no rule prefix: no rule of the graph is tested here):
   a failed write applies nothing and the log takes no more writes, as the contract says; a crash at write n
   leaves exactly n - 1 writes, a crash after write n leaves n, and after `restart` a new log finds them and
   `stored_through()` says so; a held write lets no later write pass it and is applied whole when the gate
   opens; a held "stored" keeps `stored(n)` waiting while writes go on; `writes()` counts applied writes only;
   two holds in a row; a crash while a write is held; everything on a current-thread runtime, with no sleep.
4. `components/AGENTS.md` and the crate text of `components/scripted/src/lib.rs`: say that the kit has a
   scripted store and what it is for, in the same change.

## What not to do

- No change of the interface (`core-types/src/interface/graph_log.rs`) and no change of the store in memory
  or of the shared tests. If the contract cannot express a crash or a hold, STOP and tell `main` what is
  missing, with the smallest change you would make.
- Nothing in `components/test-graph/`, `graph-runner/`, `graph-flow/` or `lib/`.
- No timing: a test never sleeps and never tries again to pass.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s7-17-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s7-17/`. While you work use `cargo check --locked -p drasi-scripted-components --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-scripted-components --no-fail-fast`,
  `cargo clippy --locked -p drasi-scripted-components --all-targets -- -D warnings`, `cargo fmt -p drasi-scripted-components -- --check`,
  `cargo test --locked --doc -p drasi-scripted-components`, and `cargo check --locked -p drasi-test-graph -p drasi-lib --tests`
  (the two crates that use the kit must still compile).
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The public words of the scripted store as signatures. How a crash and a restart are told to the logs that are open. The shared set: how many cases ran against your store, and the summary line. What the contract could not express, if anything. What the test graph needs from you for `.logged()` and `restart()` (one paragraph for the engineer of that step). Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 150 minutes.
