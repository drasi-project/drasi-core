# Stage 7, step 2: what a logged graph asks of its store

YOUR TREE IS A COPY: `<work>/.overhaul/trees/um/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/core`.
Your name for messages and labels is `s7-2`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-23` deletes parts of the older data path in `lib/src/graph/*`.
- `sd1` and `ep1` write in `graph-runner/src/*` and `lib/src/graph/engine/controller/data_flow.rs`.
- `s7-3` writes in `graph-flow/`.
- `fq2` writes in `components/state-stores/*`, `core/src/index_cache`, `core-types/src/interface/*` (documentation of traits) and
  `shared-tests/src/index/*`, `shared-tests/src/in_memory.rs`. In `shared-tests/` you add NEW files, and in a file that exists
  only the line that names your module.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

A graph of `drasi-lib` is a memory graph or a logged graph, as one choice for the whole graph. In a logged
graph every step of every component goes to ONE store whole, through one line of writes, in the order in
which it happened (rules M1, L1 to L6, A14 to A16, LG1 to LG6 of `lib/spec/rules/computation-graph.md`;
models `lib/spec/lcg.qnt` and `lib/spec/graph_flow_logged.qnt`). The flow core (`graph-flow/`) decides each
step and gives it out as a value (`Write`, `graph-flow/src/stored.rs`; `next_write`, `store`, `store_failed`).
Nothing can store that value yet: a state store today (`StateStore` in `core/src/graph/indexes.rs`, implemented
by `components/state-stores/{rocksdb, garnet}` and the memory store) gives one isolated bundle of indexes for
ONE component, with its own session (`SessionControl`, `core-types/src/interface/session_control.rs`). It has
no write for a graph, no order between components, and no answer "stored up to here".

Your step is the interface that a store implements to be the store of a logged graph, a store in memory that
implements it, and ONE set of tests that every store must pass. Steps after yours: RocksDB implements it
(step 6, 7), the runner calls it (9, 10), the test kit gets a scripted store with a hold and a failure (17).

Read first, completely: `<work>/.overhaul/surveys/stage-7.md`
(read only: sections 1, 2.2, 2.3, 2.5, 2.8, all of 3, the rows of steps 2, 5, 6, 7, 9, 10 and 17 in section 4,
and 5.3, 5.6, 5.13; where it and the code differ, the code is right and you say so); the root `AGENTS.md`,
`core/AGENTS.md`, `components/AGENTS.md`, `shared-tests/AGENTS.md`; the rules named above;
`graph-flow/src/stored.rs` (`Write`, `Part`, `Stored`, `Stored::apply`) and `graph-flow/tests/flow/{store,
writes}.rs` (how a caller takes a write and answers it); `core/src/graph/{indexes, transaction_group,
scoped_index}.rs`; `core-types/src/interface/{session_control, future_queue}.rs` (the contract "every read
during a step sees what the step wrote" is new there); `graph-runner/src/{plan, session, state, work}.rs`
and `world/commit.rs` (how a step opens and commits a session today, and `Session::commit` that ends a
commit whose caller was cut); `components/state-stores/rocksdb/src/{provider, session_state, options}.rs`
and `components/state-stores/garnet/src/{provider, session_state}.rs` (what the two real stores can do: you
change neither, but an interface that RocksDB cannot implement is wrong);
`lib/spec/overhaul/choices.md` (search "logged", and choice 53).

## What the interface must give (survey 3.1; each point is a test)

1. **One store for one graph, one owner.** A caller opens the log of a graph by the id of the graph. A second
   open of the same graph while the first is open is refused, in the same process always, and across
   processes where the store can know.
2. **Parts.** The store keeps, apart from each other: the part of the flow (keys and values that the caller
   chooses; the store gives them no meaning), and for each component, by its `ComponentId`: its indexes and
   its archive (the bundle that `create_indexes` gives today, so that a Continuous Query works unchanged),
   and a part for bytes of the component (its state, its notices: again keys and values of the caller).
3. **One write.** The write number n is ALL of one step or nothing: the changes of the flow's part (put,
   delete, delete every key with a prefix), the changes of the bytes of components, and the changes that the
   step made to the indexes of its component in its open session. With two transactions a crash between them
   leaves a half, and L4 forbids it: one commit.
4. **Order.** The store has the first n writes for some n. It refuses write n when it does not have n-1
   (a typed error), and it refuses n twice. Two components work at the same time, so two sessions on
   indexes can be open at once, and they commit in the order of their numbers.
5. **Two moments, both told.** (a) The write is applied: every later read sees it, and the next write can
   be given. (b) "The store has it": the store's promise holds for write n and for every write before it.
   For a store that syncs each commit they are one moment. For one that does not, (b) comes later and can
   come for several writes at once. The caller can wait for "stored through n" and can ask it at any time.
   The graph may be `stepsBehind` writes ahead of (b), never more (L2): the caller counts, the store only tells.
6. **What the promise survives is the store's own word** (decided, choice 54): the interface has the one
   answer "stored through n". Which failures that survives (the end of the process; the loss of power) is
   what the store states about itself (see `StateStore::durability` and `syncWrites` of RocksDB), never a
   rule of the graph. Say so in the documentation of the trait, and make the store's statement readable
   through the open log, so that a later step can show it in `status()`.
7. **Reads.** A component reads its own bytes and indexes with its own last step in them, stored or not; a
   step in progress reads its own changes (the contract of `FutureQueue` says it for one index; your
   interface says it for all of a component). At a restart the caller reads the whole part of the flow
   (a scan in key order, by prefix) and the number of the last write that the store has; the parts of the
   components stay where they are and are read when they are needed.
8. **Erasing** all of one component is a change inside one write (LG3: only a removal erases, through the line).
9. **Failure.** A write ends as: stored or applied; not applied (nothing of it is there); or "I do not know"
   (a connection that broke). After the second and the third the open log takes no more writes, and says why;
   the caller then reads the store again (the flow's `crash`). Dropping the future of a write must not leave
   a half: the commit ends or does not happen (see `Session::commit` and `uncut` in the runner).
10. **No panic, no blocking of the async runtime, current-thread runtime works** (root `AGENTS.md`).

## What to build

- **First, the call site, in 30 minutes:** write `<work>/.overhaul/scratch/s7-2/call-site.md`:
  the trait(s) as a store author implements them (signatures with one line of documentation each), and one
  step of `big-orders` as the runner will call it (open, the session on the indexes, the write, the wait for
  "stored through"), and a restart. At most 80 lines. Then go on; `main` reads it while you work and writes
  to you only if something must change.
- **Where it lives.** The survey proposes `core/src/graph/graph_log.rs`, beside `StateStore`. Check who must
  see it: the stores implement `StateStore` of `drasi-core`; the runner depends on `drasi-core-types` and NOT
  on `drasi-core`. Put it where both a store and (through `drasi-lib`, later) the runner can use it without a
  new dependency between crates, and give the reason. One home, no copy.
- **As small as it can be.** A store author implements it for RocksDB in one sitting: few methods, plain
  types (bytes, numbers, `ComponentId`), `async_trait` as the traits beside it, the errors of the crate.
  Nothing of `graph-flow` in its signatures (the store does not know the flow). No second way to do one
  thing: if the new interface can give the bundle of a component, say whether `StateStore::create_indexes`
  and it can be one call for a store author later (do not change `StateStore` now: other steps remove what
  the older path used of it; list what you would remove).
- **The store in memory** that implements it: correct, simple, used by the tests of later steps. It states
  that its promise survives nothing. It needs no hold and no failure on request: the scripted store of the
  kit (step 17) gets those.
- **One set of tests that every store passes**, as the shared suite does it for the indexes
  (`shared-tests/src/index/future_queue.rs` and how `shared-tests/src/in_memory.rs` runs it): a new module of
  `shared-tests` with one function for each point 1 to 9, each taking a store, wired for the store in memory
  now. RocksDB and Garnet are wired by their own steps: write in `shared-tests/AGENTS.md` that a store of a
  logged graph must be wired there (one line under "Invisible wiring").
  Among the cases: two components whose sessions are open at once and commit in order; a write that is
  refused out of order; a step that reads its own changes before and after the write; a restart (drop the
  open log, open again, scan) that finds exactly the first n writes; an erasure of one component that leaves
  the other; the future of a write dropped at each await (the store is whole afterwards); "stored through"
  that moves for several writes at once.

No change in `graph-flow/`, `graph-runner/`, `lib/` or a store on disk. No change of a model, a property, a
rule page or the register. The names: no "native", "legacy", "ordinary", "sink", "consumer", "computation";
the role is "state store".

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s7-2-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s7-2/`. While you work use `cargo check --locked -p drasi-core -p drasi-core-types -p shared-tests --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-core -p drasi-core-types -p shared-tests --no-fail-fast`,
  `cargo clippy --locked -p drasi-core -p drasi-core-types -p shared-tests --all-targets -- -D warnings`, `cargo fmt -p drasi-core -p drasi-core-types -p shared-tests -- --check`,
  `cargo test --locked --doc -p drasi-core -p drasi-core-types`,
  `cargo check --locked -p drasi-state-store-rocksdb -p drasi-continuous-model-query -p drasi-graph-runner --tests` (what uses the crates you touched still compiles).
  One test of `shared-tests` fails here before your change (`redis_helpers::tests::test_setup_redis` needs a container): name it and go on; start no container and no daemon. Use `--jobs 6` for your builds.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The trait(s) in full signatures (this is the call site for the owner). Where it lives and why. For each of the points 1 to 9: the test that shows it. What RocksDB and Garnet will find hard, from your reading of them. What you would remove from `StateStore` later. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 180 minutes.
