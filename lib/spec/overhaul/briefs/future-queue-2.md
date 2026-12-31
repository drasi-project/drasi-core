# Reads of a store that go around the step: three suspects

YOUR TREE IS A COPY: `<work>/.overhaul/trees/uk/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tf`.
Your name for messages and labels is `fq2`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-23` deletes parts of the older data path in `lib/src/graph/*`.
- `s7-2` writes the interface of the store of a logged graph: new files in `core/src/graph/` or `core-types/src/interface/` and NEW files of `shared-tests/`.
- `sd1` and `ep1` write in `graph-runner/src/*` and `lib/src/graph/engine/controller/data_flow.rs`.
- `s7-3` writes in `graph-flow/`.
Nobody else writes in `components/state-stores/*`, `core/src/index_cache` or the files of `shared-tests/` that exist.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

The engineer `fq1` proved and repaired two faults of the stores on disk: a read during a step that went
around the transaction of the step (the queue of delayed work, and the old node in `update_source_joins`).
With them a query with `drasi.trueLater` lost rows without an error. The contract is now written in the
trait (`core-types/src/interface/future_queue.rs`: every read during a step sees what the step wrote, and
after a rollback the store is as before), and the shared suite has cases that every store runs
(`shared-tests/src/index/{future_queue, element_index}.rs`, wired into memory, RocksDB and Garnet).

`fq1` listed more suspects and did not prove them. Each can give a query wrong rows with no error, so each
gets a test that fails, or a proof by a test that it does not fail. Read `fq1`'s brief and scratch folder
first: `<work>/.overhaul/briefs/future-queue-1.md`,
`<work>/.overhaul/scratch/fq1/`. Then the root `AGENTS.md`,
`components/AGENTS.md`, `shared-tests/AGENTS.md`, `core/AGENTS.md`.

## The suspects

1. **RocksDB, the archive: `get_element_as_at` may return a version of ANOTHER element.** Read by `fq1`, not
   run: the function does not check the prefix of the key that the iterator stops at. Write the shared case
   first (two elements with versions at different times; ask for the first one at a time before its first
   version, at a time between, and after the last; ask for an element that has no version while its neighbour
   in key order has one). Run it on memory, RocksDB and, compiled only, Garnet. If it fails: repair, and look
   at every other read of the archive and of the other indexes of both stores for the same pattern (a seek
   that trusts the first key it finds). If it passes on all: say so with the cases you ran.
2. **`ShadowedFutureQueue` (`core/src/index_cache`) keeps its remembered due time after a rollback.** Say who
   uses the index cache today (the query component on the component contract: `components/continuous-models/query/src`;
   the query engine alone; a test only). If something that runs uses it: a failing test (push in a session,
   roll back, peek), then repair so that the contract of the trait holds. If nothing that runs uses it: say
   so with the list of its callers, and do not change it (a later step of the overhaul decides whether it
   goes).
3. **Garnet: `clear` of the queue, the element index, the archive and the result index acts at once, outside
   the session.** Say what the contract of each trait says of `clear` (documentation and shared cases), what
   memory and RocksDB do, and who calls `clear` during a step (the query component when a component begins
   again? the runner?). If the three stores differ in what a caller can see: write the contract into the
   trait, a shared case, and repair the store that fails it. Garnet's tests against a real server cannot run
   here (no container, no daemon: start none): use its unit tests on the small server in memory that `fq1`
   added (`components/state-stores/garnet/src/server_in_memory.rs`), compile the rest
   (`cargo test --locked -p drasi-state-store-garnet --no-run`), and say what did not run.
4. **The reads of the older output path in the RocksDB store** (`live_results.rs`, `outbox.rs`,
   `checkpoint.rs`, `provider/output.rs`, `provider/checkpoint.rs`): `fq1` says that they read committed data
   and that only the older output path uses them. Do NOT repair them. Find out who calls them today: the
   query component on the component contract, `drasi-lib`, the shared suite, or nobody that runs. Give the
   list (file and function of each caller). It decides whether they are deleted in a later step.

One contract for every store: where you write a rule into a trait, every store follows it and the shared
suite has its case, wired into all three sites as `shared-tests/AGENTS.md` says. No change in `lib/src`, in
`graph-runner/` or in `graph-flow/`. No change of a model, a rule page or the register.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label fq2-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/fq2/`. While you work use `cargo check --locked -p drasi-state-store-rocksdb -p drasi-continuous-model-query -p shared-tests -p drasi-core -p drasi-core-types --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-state-store-rocksdb -p drasi-continuous-model-query -p shared-tests -p drasi-core -p drasi-core-types --no-fail-fast`,
  `cargo clippy --locked -p drasi-state-store-rocksdb -p drasi-continuous-model-query -p shared-tests -p drasi-core -p drasi-core-types --all-targets -- -D warnings`, `cargo fmt -p drasi-state-store-rocksdb -p drasi-continuous-model-query -p shared-tests -p drasi-core -p drasi-core-types -- --check`,
  the story tests: `cargo nextest run --locked -p drasi-lib --test management -E 'test(/stories::/)' --no-fail-fast`;
  `cargo test --locked -p drasi-state-store-garnet --no-run`; `python3 lib/spec/overhaul/rule_tests.py`. One test of
  `shared-tests` fails here before your change (`test_setup_redis` needs a container): that is known, name it and go on.
  Use `--jobs 8` for your builds.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

For each of the four suspects: proven or not, with the test and what it printed; what you repaired; the list of callers for points 2 and 4. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 150 minutes.
