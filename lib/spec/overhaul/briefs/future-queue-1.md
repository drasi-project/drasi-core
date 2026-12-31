# A query with delayed work loses rows when its indexes are in RocksDB

YOUR TREE IS A COPY: `<work>/.overhaul/trees/uh/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tf`.
Your name for messages and labels is `fq1`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-23` and `op-26` delete parts of the older data path and its observation in `lib/src/graph/*`, `lib/src/observability/*`, `lib/src/metrics/*`.
- `s6-7` changes the loop of the driver in `lib/src/management/runtime/*`.
- `sd1` repairs the end of the tasks at a shutdown (`lib/src/graph/engine/controller/data_flow.rs`, `graph-runner/src/runner.rs`).
Nobody else writes in `components/state-stores/*`, `shared-tests/`, `core/` or `components/continuous-models/query/`.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

The tutorial of Drasi Server moves its queries to a store on disk (Getting Started, step 8b). A test of that
story found the most serious defect of the overhaul so far: a query that uses `drasi.trueLater` or
`drasi.trueFor`, with its indexes in RocksDB, does not list the rows that it loaded at its start. Rows are
missing and no error is told. The same test passes with the store in memory.

The test is `story_7_a_query_with_a_timer_has_its_rows_on_disk` in
`lib/tests/management/stories/getting_started.rs`, ignored today with "finding 3". What it showed:
- `left: []`, `right: ["Antoninus", "Brian Kernighan", "Buzz Lightyear", "David"]`: the four rows never come,
  also not two seconds later.
- In a probe, the NEXT live row released all four, and its own row too, which came 20 seconds too early.
  That second symptom has no test yet.

A cause was read from the code and NOT proven: in `components/state-stores/rocksdb/src/future_queue.rs`,
`push` and `pop` use the transaction of the step, and `peek_due_time` reads the database outside it. The
query component asks for the next due time inside its step, to ask the graph for a notice
(`Step::notify_at`), so it does not see what the same step pushed, and no notice is ever asked for. The tests
of the Garnet store say that its `peek_due_time` runs outside the session "by design"
(`components/state-stores/garnet/tests/scenario_tests.rs`): that design is of the older query engine, where a
scheduler outside every session asked.

Read first: the root `AGENTS.md`; `components/AGENTS.md` and `shared-tests/AGENTS.md`;
`components/state-stores/STANDARD.md` (read only); the trait of the queue of delayed work in `core/` and
every implementation of it (memory in `core/`, RocksDB, Garnet); how the query component uses it
(`components/continuous-models/query/src`, the step and `notify_at`); the page
`lib/spec/overhaul/call-sites.md` section 1.8 (delayed work); `lib/spec/overhaul/choices.md` choice 19.

## What to do

1. **Prove the cause** with the smallest failing test, before any repair: in the RocksDB store, inside one
   open transaction, push an entry and ask for the next due time. Say what the memory store answers for the
   same calls, and what the contract of the trait says (its documentation and the shared conformance tests in
   `shared-tests/`). If the cause is another one, find it and say so.
2. **Explain the second symptom** (the live row that releases everything, and its own row 20 seconds early)
   with a test of its own that fails today. It may have the same cause or another one (for example what is
   popped when a notice comes, or the time that a pop compares with).
3. **One contract for every store.** Decide from the trait and from what the query component needs which
   answer is right: during a step, a read of the queue of delayed work sees what the same step wrote. Write
   that into the documentation of the trait, add the case to the shared conformance suite (`shared-tests/`) so
   that every store runs it, and repair each store that fails it. Repair the store, not the query component,
   unless your proof shows that the query component asks at the wrong moment; then say why.
   - RocksDB: repair and test here.
   - Garnet: its tests need a container and no daemon may be started here. Make the same repair if it is
     clear from reading, change the tests that say "outside the session by design", compile them
     (`cargo test --locked -p drasi-state-store-garnet --no-run`), and say in the report that they did not run.
   - The memory store is the reference only if it agrees with the contract you wrote down.
4. **The story.** Take the `#[ignore]` off `story_7_a_query_with_a_timer_has_its_rows_on_disk` without changing
   an assertion, and add the test of the second symptom beside it (a row with a delay is not listed before
   its time, with indexes in RocksDB and in memory).
5. Look once for the same pattern in the other reads that a step makes of a store on disk (the archive, the
   element index, the result index): a read during a step that goes around the step's transaction. List what
   you find with file and function. Repair only what a failing test of yours proves.

This is a repair of a defect, not a move of a store to another interface: the trait keeps its methods and
their signatures unless your proof needs otherwise. No change in `lib/src`.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label fq1-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/fq1/`. While you work use `cargo check --locked -p drasi-state-store-rocksdb -p drasi-continuous-model-query -p shared-tests --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- (Not for you, you change no code of `lib/src`:) the unused-code list. Skip this point:
  `cargo rustc --locked -p drasi-lib --lib --message-format=short -- --force-warn dead_code --force-warn unused_imports --force-warn unused_variables 2>&1 | grep "warning: " | sed -E 's/:[0-9]+:[0-9]+: / /' | sort > <a file in your scratch folder>`
  and compare the two files (`comm -13 before after`): every line that is new is yours to remove, and what
  only the removed code called goes with it. Give both counts in the report.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-state-store-rocksdb -p drasi-continuous-model-query -p shared-tests --no-fail-fast`,
  `cargo clippy --locked -p drasi-state-store-rocksdb -p drasi-continuous-model-query -p shared-tests --all-targets -- -D warnings`, `cargo fmt -p drasi-state-store-rocksdb -p drasi-continuous-model-query -p shared-tests -- --check`,
  the story tests: `cargo nextest run --locked -p drasi-lib --test management -E 'test(/stories::/)' --no-fail-fast`, and
  20 times with `--stress-count 20`; the tests of the memory store of `core` that your conformance case reaches;
  `cargo test --locked -p drasi-state-store-garnet --no-run`; `python3 lib/spec/overhaul/rule_tests.py`. The names of the
  packages may differ: read them from the `Cargo.toml` files, and use `--jobs 8` for your builds.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The proof of the cause (the test and what it printed before the repair). The second symptom and its cause. The contract as you wrote it into the trait. What each store did before and does now. The list of point 5. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 150 minutes.
