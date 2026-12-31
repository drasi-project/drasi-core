# The stores, third pass: keys that are not apart, and two wrappers that forget a rollback

YOUR TREE IS A COPY: `<work>/.overhaul/trees/up/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tf`.
Your name for messages and labels is `fq3`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `op-27` deletes the pipes of the older data path in `lib/src` and in `components/contracts/src`.
- `s7-3` writes in `graph-flow/`.
- `s7-17` writes in `components/scripted/`.
A later engineer will add `components/state-stores/rocksdb/src/graph_log.rs` and change `provider.rs` and `session_state.rs`
there: in those two files change only the lines that a repair forces, and name them in the report.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

## Why

Two passes over the state stores found and repaired six reads that went around the step of a component
(the plan `lib/spec/overhaul/plan.md`, 8.1, finding 3; briefs `future-queue-1.md` and `future-queue-2.md` in
`<work>/.overhaul/briefs/`). The second pass found five more faults and repaired none of them.
Each is a wrong answer of a store that a query would give its user, so each is repaired now, with a test
that fails first. The contract of a store is in the traits of `core-types/src/interface/` and in the shared
suite (`shared-tests/src/index/`), which memory, RocksDB and Garnet (on its small server in memory,
`components/state-stores/garnet/src/server_in_memory.rs`) all run.

Read first: the root `AGENTS.md`; `shared-tests/AGENTS.md`; `core/AGENTS.md`; the report of the second pass in
`<work>/.overhaul/scratch/fq2/` (`probes.out` and the `*-before.out` files show the form of a
proof); how the shared cases are written and run by each store (`shared-tests/src/index/{element_index,
future_queue, result_index}.rs`).

## The five faults. For each: a shared case that fails first, then the repair, then the case passes on every store

1. **RocksDB: two elements with one key.** `hash_element_ref` (`components/state-stores/rocksdb/src/element_index.rs`)
   joins the id of the source and the id of the element with nothing between them. A probe stored the
   element "1x" of the source `orders` and read it back as the element "x" of the source `orders1`. Make the
   key unambiguous (the length of the first part before it, for example). Look at EVERY place of the RocksDB
   store that makes a key from two or more texts (the archive, the result index, the future queue, the
   partition and source-join keys) and give each the same proof: a shared case with two pairs of ids that
   join to the same text. The stored form changes; there is no migration (the root `AGENTS.md`: no users yet).
2. **Garnet: keys that are not apart when an id holds a colon** (`source:element`; read from the code, not yet
   shown). The same shared cases must show it or show that it is not so. Repair it the same way.
3. **Garnet: the archive keeps two versions of one time** (read from the code). First find what the
   contract says: what do memory and RocksDB do when an element is written twice with the same effective
   time? Write the answer into the documentation of the trait, add the shared case, repair the store that
   differs.
4. **`encode_sortable_f64`** (grep the name) orders negative fractions wrongly (read from the code). A unit test
   over a list of numbers that holds negative fractions, zero, both infinities and the largest and smallest
   values: the bytes must sort as the numbers do. Then every place that sorts by those bytes gets one shared
   case with negative fractions (an aggregate that keeps a sorted set, for example min and max).
5. **`CachedElementIndex` and `CachedResultIndex`** (`core/src/index_cache/`) keep what a rolled-back step wrote
   (probes of the second pass: after a write and a rollback the cached index still gave the element, and
   the cached result index gave the accumulator and a count of 1 where 0 is right). The wrapper for the
   future queue with the same fault was removed in the second pass, because a wrapper cannot learn of a
   rollback. Only `components/state-stores/garnet/tests/scenario_tests.rs` and
   `core/src/query/tests/optional_context_work.rs` use these two. Remove both, and `lru.rs` and the module
   `index_cache` if nothing else uses them; the two tests ask the store directly and keep every assertion.
   A setting or a builder call that only chose the cache goes with it (search `cache_size`, `with_cache`,
   `IndexCache`); if a setting of a store's configuration would go, list it in the report instead of
   removing it, and say who reads it.

Then one sweep, with reading only: every other key of the two stores that is made of parts, and every
other order of bytes that must follow an order of values (times, numbers, texts with a prefix). List what
you checked and what you found, one line each. Repair what you can prove with a failing shared case inside
your budget; list the others.

## What not to do

- No change of `lib/`, `graph-flow/`, `graph-runner/`, `components/scripted/`, `components/contracts/`.
- Do not touch the reads of the older output path (`live_results.rs`, `outbox.rs`, `checkpoint.rs`, and
  `core/src/graph/{scoped_index/output,group_outbox}.rs`): a later step deletes them.
- No container and no daemon: the tests of Garnet that need a real server stay as they are (they are
  compiled only). Say in the report which of your repairs a real server has never seen.
- `lib/docs/` and every README are documents for people: do not edit them. List each sentence there that
  your change makes untrue.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label fq3-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/fq3/`. While you work use `cargo check --locked -p drasi-state-store-rocksdb -p drasi-state-store-garnet -p drasi-continuous-model-query -p shared-tests -p drasi-core -p drasi-core-types --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-state-store-rocksdb -p drasi-state-store-garnet -p drasi-continuous-model-query -p shared-tests -p drasi-core -p drasi-core-types --no-fail-fast`,
  `cargo clippy --locked -p drasi-state-store-rocksdb -p drasi-state-store-garnet -p drasi-continuous-model-query -p shared-tests -p drasi-core -p drasi-core-types --all-targets -- -D warnings`, `cargo fmt -p drasi-state-store-rocksdb -p drasi-state-store-garnet -p drasi-continuous-model-query -p shared-tests -p drasi-core -p drasi-core-types -- --check`,
  `cargo nextest run --locked -p drasi-state-store-garnet --lib --no-fail-fast -E 'not test(/session_state::tests::(begin|commit|drop|inner|nested|outer|rollback|triple)/)'`,
  `cargo test --locked -p drasi-state-store-garnet --no-run`, and `cargo check --locked --workspace --all-targets`.
  One test of the shared suite fails on a machine with no container (`redis_helpers::tests::test_setup_redis`): it failed before you, say so and leave it.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

For each of the five faults: the failing output before, the repair in one sentence, and the stores that run its case. The sweep: what you checked and found. Each stored form that changed. Settings that would go. Sentences of documents for people that are now untrue. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Both counts of the unused-code list. Say plainly what
you could not confirm.

Budget: 180 minutes.
