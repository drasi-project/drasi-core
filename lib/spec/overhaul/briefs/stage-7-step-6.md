# Stage 7, step 6: RocksDB keeps the log of a logged graph

YOUR TREE IS A COPY: `<work>/.overhaul/trees/uq/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb2`.
Your name for messages and labels is `s7-6`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `fq3` repairs keys and orders in the stores: `components/state-stores/rocksdb/src/{element_index*, result_index.rs,
  future_queue.rs}`, `components/state-stores/garnet/*`, `core/src/index_cache/*`, `shared-tests/src/index/*`. Do not edit those.
- `op-27` deletes the pipes of the older data path in `lib/src` and in `components/contracts/src`.
- `s7-3` writes in `graph-flow/`; `s7-17` writes in `components/scripted/`.
You write: `components/state-stores/rocksdb/src/graph_log.rs` (new) and what it needs in `provider.rs`, `session_state.rs`,
`options.rs`, `lib.rs` of that crate; its tests; `core-types/src/interface/durability.rs` (one field, see below).
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

A logged graph sends every step of every component to ONE store, whole and in order (rules L1 to L6 of
`lib/spec/rules/computation-graph.md`). What the graph asks of that store is an interface now:
`core-types/src/interface/graph_log.rs` (`GraphLogStore`, `GraphLog`; read ALL of its documentation, it is the
contract), with a store in memory and one set of tests that every store must pass (`shared_tests::graph_log`,
`shared-tests/src/graph_log.rs`; `shared-tests/src/graph_log/in_memory.rs` shows how a store is given to the
set, and a slow store that fails). No store on disk implements it. The benchmarks of the stage and the crash
tests need a real disk, and a real store shows early whether the interface is right. RocksDB is first.

Today the RocksDB store (`components/state-stores/rocksdb/`) opens ONE DATABASE FOR EACH COMPONENT
(`create_indexes` in `provider.rs`, `open_unified_db`), with a session for that component
(`session_state.rs`: one transaction of a `TransactionDB`). A logged graph needs one database for the whole
graph, because one write holds the step of a component and the flow's own records together.

Read first: the root `AGENTS.md`; `components/AGENTS.md`; the interface and the shared set named above;
`components/state-stores/rocksdb/src/{provider, session_state, options, storage_format, owners}.rs`; the survey
`<work>/.overhaul/surveys/stage-7.md`, sections 3.1 to 3.3; the report of the engineer of the interface, the part
"Hard for RocksDB": `<work>/.overhaul/scratch/s7-2/call-site.md` and the status row "stage 7, step 2" of
`lib/spec/overhaul/status.md` if it is there.

## What to build (this step: the log and the bytes; the indexes are the NEXT step)

1. `GraphLogStore` for the RocksDB store: `open_log(graph_id)` opens (or creates) ONE database for the
   graph under the store's path, beside the databases of today, which stay as they are. One owner: a second
   `open_log` of the same graph is `AlreadyOpen` in the same process, and RocksDB's own lock refuses another
   process (say in the report what the error is then). After a drop without `close` a new open works, as
   the contract says.
2. `write`: one RocksDB transaction for one `GraphWrite`: the check of the number, every `LogChange` in its
   order (`Put`, `Delete`, `DeletePrefix`, `Erase` of the bytes of one component), and the number of the
   write itself, all or nothing. The keys of `LogPart::Flow` and of each `LogPart::Component` are apart, and
   two components are apart also when the id of one is the beginning of the id of the other: make each
   key from its parts with their lengths, and prove it with a test (a fault of this kind was just found in
   this store). `scan` gives raw byte order within a part, as the contract says.
3. "Stored": a commit does NOT wait for the disk unless the store's own `syncWrites` is on. `stored(n)` is
   where the wait is: it syncs the write-ahead log when it must and answers with the highest number that
   the sync covered, so one sync answers for many writes. `stored_through()` just after an open is the
   number that the database holds. Reads see every applied write at once, synced or not.
4. What "stored" survives is the store's own word (choice 54 of `lib/spec/overhaul/choices.md`: read it).
   `StorageDurability` (`core-types/src/interface/durability.rs`) says today only whether data survives the
   end of the process. Give it a second field for the loss of power, with the same three answers
   (`FailureSurvival`), a constant for "survives both", and the right value in each constant that exists
   (a store that says nothing about power answers "not guaranteed" there, never "unknown" by accident:
   look at what `is_volatile`, `intersection` and `require` should do with the new field, change only what
   must change, and list every user of the type whose meaning you changed). The log of RocksDB then says:
   the end of the process always; the loss of power for a write that `stored` has answered for, and with
   `syncWrites` for every applied write. Its documentation says this in plain words.
5. A failure: when the database refuses or fails a write, the answer is `NotApplied` or `Unknown` as the
   contract says, and the log takes no more writes. A write whose caller is gone (the future is dropped)
   is whole or not there; it never leaves a transaction that a later call rolls back or commits.
6. `indexes(component)`: the NEXT step puts the element index, the archive, the result index and the future
   queue of every component into this database and into the transaction of `write`. In this step it
   answers with an error that says so (use the variant that the contract has for "this store cannot"; if
   none fits, tell `main` which is missing, do not add one). Prepare for it: the transaction of a write must
   be reachable for a session of a component, and your report says how.
7. Tests: the cases of the shared set that need no index, run against a database in a temporary folder
   (say which cases wait for the next step, by name); a restart (close, open: every write is there, the
   number goes on); an end without `close` (drop everything, open: the applied writes are there); a sync
   that answers for several writes; the keys are apart; an erasure of one component leaves the others and
   the flow's part; 10,000 writes of one small `Put` each, timed with and without `syncWrites`, as a test
   that only prints its two times (ignored by default, named `speed_of_…`): give both numbers in the report.

## What not to do

- No change of the interface or of the shared set. If the contract cannot be kept by RocksDB, STOP and
  tell `main` what and why, with the smallest change you would make.
- Nothing in `lib/`, `graph-runner/`, `graph-flow/`, `components/scripted/`, the Garnet store.
- `create_indexes` and the databases of a component stay as they are: a memory graph uses them.
- No timing in a test that judges: only the speed test prints times.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s7-6-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s7-6/`. While you work use `cargo check --locked -p drasi-state-store-rocksdb -p drasi-core-types -p drasi-core -p shared-tests --tests` and only the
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
  `cargo check --locked --workspace --all-targets` (the new field of `StorageDurability` reaches many crates).
  One test of the shared suite fails on a machine with no container (`redis_helpers::tests::test_setup_redis`): it failed before you, say so and leave it.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The layout of the database: column families and the form of each key. How `stored` syncs, and what it answers. The new field of `StorageDurability` and every user whose meaning changed. The shared cases that ran, and those that wait for the indexes. The two times of the speed test. What the next step needs from you to put the indexes into the transaction of a write. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 210 minutes.
