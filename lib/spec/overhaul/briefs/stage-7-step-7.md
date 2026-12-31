# Stage 7, step 7: RocksDB keeps the indexes of every component in the database of the logged graph

YOUR TREE IS A COPY: `<work>/.overhaul/trees/uv/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb2`.
Your name for messages and labels is `s7-7`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-29` changes the registry of component types in `lib/src`, `components/contracts/src`, `components/scripted/`,
  `components/test-graph/` and the query component.
- `o3` and, after it, another engineer write in `graph-runner/`. A third works on the design models (not in your tree).
You write only in `components/state-stores/rocksdb/` (its `src/` and its tests). If a file outside it must change,
STOP and tell `main` which file and why.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

A logged graph sends every step of every component to ONE store, whole and in order (rules L1 to L6 of
`lib/spec/rules/computation-graph.md`; one step of a component is one transaction). Step 6 made the RocksDB
store keep the line of writes and the bytes of the state of a logged graph in one database
(`components/state-stores/rocksdb/src/graph_log.rs`). The indexes are not in it: `indexes()` answers
`IndexError::NotSupported`, and a write that names a session answers `GraphLogError::NoSession`. So a query
component cannot work in a logged graph on RocksDB, and nine cases of the shared set cannot run there.

After this step the element index, the archive, the result index and the future queue of every component
are in the database of the graph, and one step of a component is ONE RocksDB transaction: its index changes,
the changes of its write and the number of the write commit together, or none of them does.

## Read first

- `<work>/.overhaul/surveys/stage-7.md`: sections 2.2 and 3.1 to 3.4, the row of step 7 in section 4 and the notes
  under the table (note b is about what step 10 needs from you).
- The contract, with all its rustdoc: `core-types/src/interface/graph_log.rs` (`GraphLog::indexes`,
  `GraphWrite::session`, `LogChange`, `GraphLogError::NoSession` and `SessionIsOpen`).
- The reference: `core/src/in_memory_index/in_memory_graph_log.rs`. Read how the handles of an `IndexSet`
  write into the session that the next write of that component takes, and what a read sees meanwhile.
- The shared set: `shared-tests/src/graph_log.rs`, and `graph_log/in_memory.rs` for how a store is given to it.
- Step 6 in your tree: `graph_log.rs`, `graph_log/tests.rs`, `session_state.rs`, `provider.rs`, `owners.rs`,
  `storage_format.rs`, and the index files (`element_index*`, `result_index.rs`, `future_queue.rs`, the
  archive). Their keys were repaired on 2026-12-30: the length of a source id stands before it, and a key of
  a sorted set has 16 bytes. Build on those forms.
- What the engineer of step 6 left for you (his words): "`Database::commit(transaction, number, changes)` takes
  any transaction, so `write` passes the session's one instead of a new one. Still to do: a
  `RocksDbSessionState` for each component on `Database::db`, with a way to take its transaction out; a `begin`
  that waits for `turn`; the component prefix in every index key; the index column families; an erasure of
  them; `SessionIsOpen`." Check each of these against the code before you rely on it.

## What to build

1. `indexes(component)` of the log of a logged graph gives the index set of that component in the database of
   the graph: everything that `create_indexes` of this store gives a component of a memory graph, with the
   same behaviour.
2. Every key of an index names its component, so that two components never share a key, and
   `LogChange::Erase(component)` takes all index data of that one component and nothing else. Choose between
   a prefix in the key and column families for each component, and say why (a graph can have hundreds of
   components, and they come and go while it runs).
3. One session with the log. What a component changes through its handles since its last write is a part of
   its NEXT write (`GraphWrite::session`): one transaction has the index changes, the `changes` of the write
   and the number of the write, and it commits once. Inside a step a read through the handles sees the
   changes of that step. A write that fails takes none of it and ends the log, as the contract says. Give
   `SessionIsOpen` and every other error where the rustdoc of the contract says so.
4. Two components work at the same time in a runner. Say in the report what RocksDB does when two sessions are
   open at once and their writes come in the order of their numbers, and show it with a test.
5. `stored(n)`, the one owner and the answers about durability stay as step 6 made them.
6. The tests. All eleven cases of the shared set run on RocksDB, with `syncWrites` and without it. The tests
   that this crate runs today on the indexes of a component's own database run also on the indexes that a
   log gives (find how the crate gives a store to the shared index tests, and do the same). Add tests of
   your own for: an erasure that takes the indexes of one component and leaves those of another; an end
   without `close` while a session has changes (open again: none of them is there); a restart (close, open:
   the indexes are as the last write left them); 10,000 steps, each with one index change and one change of
   the flow's part, timed with `syncWrites` and without it, as a test that only prints the two times
   (ignored by default, named `speed_of_…`).

## What not to do

- No change of the interface (`core-types`) or of the shared set (`shared-tests`). If RocksDB cannot keep the
  contract, STOP and tell `main` what and why, with the smallest change that you would make.
- Nothing in `lib/`, `graph-runner/`, `graph-flow/`, `components/scripted/`, `core/`, the Garnet store.
- `create_indexes` and the databases of a component of a memory graph stay as they are.
- No reading of data that an older build stored: there are no users, and the stored forms may change.
- Nothing deletes the database of a graph yet, and `inventory()` does not list it. Leave that; say in the
  report what a deletion would have to remove after your change.
- No timing in a test that judges: only the speed test prints times.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s7-7-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s7-7/`. While you work use `cargo check --locked -p drasi-state-store-rocksdb -p drasi-core-types -p drasi-core -p shared-tests --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-state-store-rocksdb -p drasi-core-types -p drasi-core -p shared-tests --no-fail-fast`,
  `cargo clippy --locked -p drasi-state-store-rocksdb -p drasi-core-types -p drasi-core -p shared-tests --all-targets -- -D warnings`, `cargo fmt -p drasi-state-store-rocksdb -p drasi-core-types -p drasi-core -p shared-tests -- --check`,
  `cargo check --locked --workspace --all-targets`.
  One test of the shared suite fails on a machine with no container (`redis_helpers::tests::test_setup_redis`): it failed before you, and it is not yours.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The layout: the column families and the form of each key, with the component. How one step becomes one transaction: who begins it, who commits it, what a read sees. What happens to an open session at a failed write, at `close` and at an end without `close`. Two sessions at once. The shared cases by name, with and without `syncWrites`. The two times of the speed test. What a deletion of a graph would have to remove. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 150 minutes.
