# Brief: stage 7, step 20: what is left of the older durability leaves the stores

STEP 7-20: a store keeps the indexes of a component and the log of a graph, and nothing else. The checkpoint, the
outbox, the live rows and the shared transaction of several components go. Nobody writes them any more.

It waits for nothing. In `drasi-lib` it changes two lines of `component_stores.rs`, two of `specification.rs` and a few
tests, so it can run beside every step of stage 7 and of 8.2.

You work in `<checkout>`, which the primary names, with his environment file, as the only writer there. You commit
nothing: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. Every cargo command and every loop
of runs goes through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`, one cargo command at a time.
Written on 2027-01-01 by reading (b85156708): nothing was run. A fault beside your tasks is one line in your report.

**Read first:** `plan.md`, stage 7, 7.5, and the open points (3) after step 2 and (5) after finding 3 of 8.1;
`ComponentStore::open` in `lib/src/graph/component_stores.rs`; `core/src/graph/indexes.rs`.

## What is really left of step 20

| The plan says | Today (read) |
|---|---|
| Take out the older durability | The names of 7.5 (`ComponentRecovery`, `SharedStorageGroup`, `graph/recovery/`) are gone from the build. What is left is this brief: about 14,000 lines, most of them whole files and their tests. |
| Replay | Done. The flow core replays the runs of both logged models (`graph-flow/tests/flow/replay.rs`). The runs of a logged runner, one with a crash too, replay on a second flow (`replays` in `graph-runner/tests/runner/observed.rs`; `l1_l3_l4_a_recorded_run_with_a_crash_replays`). |
| Benchmarks | The step `speed` of 8.6. A logged graph adds to it: the hop, and `orders` -> `big-orders` -> `email` with the real query, over the log in RocksDB, at `stepsBehind` 0 and 100; and the peak of memory of one load of 100,000 rows. |
| Headers, gate | The finished patch; the primary |

## What is there

`big-orders` is a query with `stateStore: disk`. When it opens, RocksDB makes a database with the column families of its
indexes and three more: `stream_state`, `outbox` and `live_results`. They stay empty: the query on the contract keeps
its rows in its state. DrasiLib reads one thing of all this. `ComponentStore::open` asks
`bundle.atomic_result_transaction().is_ok()` to know whether the store can undo a step that fails, and a store can say
so only when it also gives the three writers.

## The tasks, in this order. After each one the build is whole

1. **One word for the one fact** (`core/src/graph/indexes.rs`). `IndexBundle::new(set)` is a bundle that cannot undo a
   session, and `IndexBundle::atomic(set)` is one that can. `is_atomic()` tells it, and `ComponentStore::open` asks it.
   `with_cleanup` and `with_durability` stay. Both stores, `InMemoryStateStore`, `StoreInMemory`
   (`component_stores.rs`), and the tests `marked_store.rs`, `quick_updates.rs` and `data_flow.rs` of `drasi-lib` take
   the new two. `try_new` stays until task 4, for the tests that go then.
2. **RocksDB.** `checkpoint.rs`, `live_results.rs`, `outbox.rs`, `provider/checkpoint.rs` and `provider/output.rs` go,
   with their column families (`plugin.rs`, `sizing.rs`). The number of the stored form goes up by one
   (`storage_format.rs`): a folder from before is refused with the words of today, and no older data is read.
3. **Garnet**, the same: `checkpoint.rs`, `live_results.rs`, `outbox.rs`, `output_scope.rs`, `provider/checkpoint.rs`,
   three prefixes of keys, and the number of the form.
4. **`core` and `shared-tests`.** `graph/group_outbox.rs`, `graph/transaction_group.rs`, `graph/transaction.rs`,
   `graph/scoped_index/output.rs`, the three `in_memory_*` files of a checkpoint, an outbox and live rows, and
   `index/output.rs` go. So do `IndexBundle::try_new` with `BundleResource`, the three fields of `CreatedIndexes`,
   `StateStore::transaction_group` and `state_store_dependency`. `Transaction` keeps what `made_with.rs` calls:
   `for_processing`, `run`, `resources`, `recovery_required`, `shutdown`. `QueryExecution` is a helper of tests only
   (`mutation_integrity.rs` in `core` and in `lib`, and the new file below): it keeps what they call.
5. **`core-types`.** `checkpoint_store.rs`, `live_results_writer.rs`, `outbox_writer.rs`, and of `storage_identity.rs`
   the keys that nobody has then. `SourceCheckpoint` stays: the sources have it. In `query-common` only
   `QueryPublicationCheckpoint::stage` and `query_reset_key` go. `ResourcePurpose::Checkpoint` and `Outbox` go
   (`lib/src/graph/engine/specification.rs`).
6. The comments and the two README files that name these parts: `lib/src/state_stores.rs`, `lib.rs` of both stores.

`core-types` and `core` are under everything, so each change of them builds the whole workspace. Make the edits of a
task in all crates first, and look with `cargo check` on `-p drasi-core -p drasi-state-store-rocksdb -p
drasi-state-store-garnet -p shared-tests` before the rest.

## The tests

- **Go, with what they test:** `outbox_live_results_tests.rs` of both stores, `outbox_throughput_probe.rs`,
  `result_transactions/`, in `core/src/graph/tests.rs` those of a group and of a retirement, and the cases of a
  checkpoint in the shared suite. The report has their number for each file.
- **Change:** `identity_storage.rs`, `storage_path.rs`, `cf_sizing_tests.rs`, `scenario_tests.rs` of both stores and
  `resources.rs` of Garnet lose the lines on these parts.
- **Stay, in a new file `components/state-stores/rocksdb/tests/graph_store.rs`**, because they are about indexes:
  `relationship_query_executes_through_scoped_lazy_index_streams`,
  `graph_and_core_queries_with_same_id_use_separate_persistent_storage`, and the half of
  `failed_commit_rolls_back_every_graph_resource` and of
  `cancelled_hook_rolls_back_output_and_rejects_unsafe_same_instance_retry` that looks at the indexes.
- **New, one:** `a_store_that_cannot_undo_a_step_is_refused` (`lib/tests/management/stores.rs`). `big-orders` names a
  store that the program gives as `InMemoryStateStore`, and its failure says so. No test has that sentence today. The
  test in `storage_format.rs` that refuses an older form gets the form of today as one more.

## What is not in this step

- The Host SDK, and what the plugin SDK, the plugin ABI and `query-common` have for a query in a plugin: stage 9. The
  Host SDK is out of the build and does not compile against this; that is known.
- `IndexBackendPlugin` with its two implementations: only the stores' own tests use them. One line for `later.md`.
- `docs/reference/pipe-qos.md` and `transaction-model.md`, which describe removed parts: the documents for users, when
  the owner has them updated.
- *Several writes in one answer of the store* (`plan.md`, after step 10): a step of its own before the benchmark, and it
  has no brief yet.

## Done means

fmt; clippy of the whole workspace with `--all-targets -- -D warnings`, once; `python3 ci/check_code_names.py`; all
tests of the six crates and of `drasi-lib`, `drasi-graph-runner`, `drasi-test-graph`; `python3 lib/spec/conformance.py`
once, 0 known differences, 0 not allowed; each new or changed test 50 times with 16 at once (`repeat.py`). No long runs.

120 minutes. Stop then and report where you are: after each task all is whole, and 6, 5 and 4 are the ones to leave. The
report: the lines and the tests that went, for each crate; each test that you kept and why; your decisions; and one line
for each thing that you found and left.
