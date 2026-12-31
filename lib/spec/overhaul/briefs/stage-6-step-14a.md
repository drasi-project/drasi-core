# Stage 6, step 14a: the keeping of the configuration ends at an object of the program

YOUR TREE IS A COPY: `<work>/.overhaul/trees/wi/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb`.
Several engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=4 NEXTEST_TEST_THREADS=4` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`. Your share is 4 processors, also for
repeated runs: never run more than 4 test programs at once.
Your name for messages and labels is `s6-14a`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- One engineer writes new test files under `lib/tests/management/` (`unit_replay.rs`, `unit_runs/`) and one
  `mod` line in `lib/tests/management/main.rs`. He uses `lib/tests/support/` as it is: in `kept_store.rs`
  only add, and change no helper that is there.
- One engineer works in `graph-runner/` and at one place of
  `lib/src/graph/engine/controller/data_flow/logged.rs`. Change nothing there.
- One engineer will work in the engine (`lib/src/graph/engine/`, `lib/src/graph/component/lifecycle/`).
  Change nothing there. If a task cannot be done without a change of the engine, tell `main` first.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.


## What this step is
"Rule n" is a rule of `lib/spec/rules/drasilib-as-a-unit.md`. "AoN" is all-or-nothing. `mgmt/` is
`lib/src/management/`, `rt/` is `lib/src/management/runtime/`. A model action or property without a file name
is in `lib/spec/drasilib_unit.qnt`. An instance "keeps" when its configuration store is persistent. "The
point" is the acceptance of the first object of the program in an instance that keeps.

The example: the source `orders`, the continuous model `big-orders` with its data in the store `disk`, and the
reaction `email`. The program built the object of `email` itself. The configuration on disk has `orders` and
`big-orders`, at revision 4.

```rust
let email = Entry::object(Email::new(client)).input("big-orders").bootstrap(Bootstrap::None);
core.add_reaction("email", email).ending_persistence().await?;       // accepted as revision 5
core.status().persistence        // Persistence::Ended { last_on_disk: 4 }
```
- **Today** the second line is refused: "this version cannot end the keeping of the configuration on disk
  yet".
- **The design.** Rule 47: the instance takes the object, and from then on every change is in memory only.
  Rule 48: the store has the configuration as it was just before, and a new instance starts from there. Rule
  49: the keeping does not start again in this instance, also when `email` is removed; a host can read this,
  and which revision is the last on disk. Rule 46: components still keep their data on disk.
- **The model.** `accept` sets `keeping` to false and `keptUntil` to the revision before, and leaves `store`
  as it is, in both modes. `putBack`, `takeSnapshot` and `deleteSnapshot` write the store only while
  `keeping`. `newInstance` starts from the store, keeps again, and has lost the data of each component that
  the stored configuration does not have. Properties: `keepingEndsAtTheFirstSuppliedObject`,
  `storeKeepsThePointBefore`, `storeHasTheConfigurationWhileKeeping`.
- **This step (14a)** makes that true in DrasiLib.
- **The next steps**: 14b, the data that a next instance must erase; 14c, the replay of 6.7; 14d, the headers
  of the three models.

## What is there
The refusal and the word:
- `lib/src/lib_core/api.rs`, `may_keep_no_longer`: without the word `DrasiError::WouldEndPersistence`; with it
  `Refused`. It runs outside the turn of the driver, after the look-up of an earlier receipt, and also from
  `preview_action`. It reads `Management::is_persistent`.
- `mgmt/request.rs`: `RequestOptions::ending_persistence` and `ChangeRequest::ending_persistence`. The doc of
  the second says that this version cannot end the keeping. `ApplyOptions` has no such field.
- `lib/src/builder.rs` refuses an object when the store is persistent, and names the way out.
- `lib/src/status.rs`: `Persistence { Kept, Memory }`, in `InstanceStatus::persistence`. `status_of`
  (`api.rs`) makes it from `ManagementStatus::persistent` (`lib/src/management.rs`), a `bool`.

The store:
- `mgmt/store.rs`: `ConfigurationStore::is_persistent` is fixed for the life of a store. `open` gives a
  `ConfigurationSession` with "exclusive management ownership". The calls that can write are `commit`,
  `complete_updates`, `end_change`, `initialize_if_absent`, `delete_snapshot` and `new_request_id`. A session
  can read one receipt by its ID. It cannot list the receipts.
- `mgmt/journal.rs`, `StoredConfiguration`, and `mgmt/memory.rs`, `MemoryConfigStore`, hold a configuration in
  memory. `StoredConfiguration::new` starts empty at revision 0. Nothing makes one that goes on from a
  configuration that was read.

How an acceptance is written: `Driver::accept` -> `accept_operation` (`rt/prepare.rs`) ->
`Driver::commit_prepared` (`rt/driver.rs`). That is one `commit`, then `load`, then `adopt_committed`. When
the answer of the store is not known, the driver is "unconfirmed" and reads the store again.

Who holds the session, or reads whether the instance keeps:

| Where | What it does with it |
|---|---|
| `rt/driver.rs`, `Driver::store` | commits, loads, completions, new request IDs, the close at the end |
| `rt/serve.rs`, `Reads::store` | a copy made once in `Driver::run`: receipts, the journal, the snapshots |
| `lib/src/application/configuration.rs`, `ConfigurationJournal` | the source of configuration changes |
| `rt/open_change.rs`, `rt/open_change/steps.rs` | put-back, completions and end of an AoN change |
| `rt/update_planning.rs`, `unbuilt_erasures` | reads the journal from its start |
| `rt/basis.rs`, `Basis::persistent` | set once at the open; also used by `commit_prepared`, `realize` |
| `mgmt/pruning.rs`, `owns_configuration` | set at the open; whether the orphan pruning runs |

Three traps:
- `commit_prepared` refuses a receipt whose `durable` differs from `Basis::persistent`. A restore of a
  snapshot goes this way. So a repeated restore from before the point would fail once `persistent` is false.
- `adopt_committed` publishes the status on a path of its own for the opening and the put-back of an AoN
  change, and does not set `persistent` there. An AoN change that brings `email` would not tell the host.
- `validate_committed` compares the revision with the one before. A read of the disk after the point gives an
  older revision and would be reported as an error.

Already there, and not to be made again: the object in a request in both modes, `Basis::supplied`, the refusal
of a change of `email` other than its removal, and `DrasiError::HoldsSuppliedObject` for `save_snapshot` and
`export_definition`.

## Tasks
1. **The driver decides.** A request with an object and the word is taken by an instance that keeps. The
   driver decides it in its turn, with the configuration it then has. Without the word the answer stays
   `WouldEndPersistence`, and nothing changes. After the point no request needs the word.
2. **Only an acceptance ends the keeping** (`answer`, `accept`). A request that is refused, a repeated one,
   one with a wrong revision, one during an open AoN change, and a preview leave the keeping as it was.
3. **The order at the point.** First an earlier write whose answer is not known is settled from the store.
   Then the request is accepted in memory. The disk gets no write for it, and no mark. So a crash at any
   moment leaves revision 4 on disk, and there is no moment at which half of the step is there.
4. **Nothing is written to the disk after the point**: no commit, no end or put-back, no snapshot, no deletion
   of a snapshot, no request ID, no new value of a reference.
   One write is the exception: the completion of an update that was accepted before the point is still
   written (`complete_updates`), because the disk has that revision;
   the configuration and the revision on disk do not change. When that write fails it is logged and nothing
   else happens: the next instance does the update again, as after a crash before a completion. The session on
   disk stays open until the instance closes, so no second instance opens it, and is closed then.
5. **The instance goes on from where it was.** The next revision follows the last one. The journal, the
   snapshots and the receipts from before the point can still be read (`journalEntriesDoNotChange`,
   `snapshotsDoNotChange`, `aRequestIsAcceptedOnce`). A repeated request from before the point, also a restore
   of a snapshot, gets its first receipt, which says `durable: true`. A receipt of a later request says
   `durable: false`. A snapshot that is deleted after the point is gone for this instance and stays on disk.
6. **Every holder in the table changes at the same moment.** A reader of the source of configuration changes
   gets each change once and in order, over the point.
7. **Later requests work as in an instance in memory**: a definition, a merge, a removal, `make_permanent`,
   AoN, a put-back. The put-back of the change that brought `email` puts the configuration back in memory; the
   keeping stays ended (`putBack`). After the removal of `email`, `save_snapshot` and `export_definition` work
   again, and a snapshot is in memory only.
8. **A host can read it** in `status()` and gets it through `watch()`, from the acceptance on, in both modes:
   the keeping has ended, and the last revision on disk (rule 49), as `Persistence::Ended { last_on_disk }`, a
   third value beside `Kept` and `Memory`. It never changes back.
9. **A new instance on the same store** starts from revision 4, has no `email`, no later entry and no later
   snapshot, and keeps again (`newInstance`).
10. **A preview** of a request with an object and the word says that the keeping would end (a field
    `ends_persistence` of the preview), and ends nothing. Without the word it gives `WouldEndPersistence`, as
    the request does. `ApplyOptions` gets no field for the word: a definition holds no object.
11. **A look-up of a receipt from before the point** that the disk cannot answer gives the error of the
    store, as before the point. Each part of the journal keeps the limit of its store: the entries from
    before the point as the disk has them, the later ones in memory.
12. **The texts are true**: the docs of `ending_persistence`, `WouldEndPersistence`, `Persistence`,
    `ConfigurationStore::is_persistent`, `lib/src/lib.rs`, and in `lib/AGENTS.md` the bullet on an object of
    the program. The doc of `ComponentInfo::kind` (`status.rs`) says `None` for an object of the program,
    which is not so since step 11a.

## Decided for you
- `choices.md`, step 11, pick 5: an instance that keeps refuses an object "until step 14 makes the keeping
  end". Pick 6: the builder of such an instance refuses an object, and the way out is to add it after the
  build with the word. That stays. Pick 8: one object for each `add_` request.
- `choices.md`, step 11, pick 1: the only change of `email` is its removal.
- `call-sites.md`, section 3.1: "Without `.ending_persistence()` such an instance refuses the request."
- `call-sites.md`, the table of what goes: `status().persistence` "also has the last revision on disk".
- `choices.md`, choice 50: the opening of an instance moves no revision.
- Rule 45: the whole configuration is no longer kept, not only the entry of `email`.
- `plan.md`, stage 10: the redb store is out of the build until then. The tests use `KeptStore`.
- By main, on what the draft left open (these are in `choices.md` of the main tree, "The keeping ends at an
  object of the program", not in your copy): the third value of `Persistence`; the completion of an earlier
  update is still written; a look-up that the disk cannot answer gives the store's error; each part of the
  journal keeps the limit of its store; the preview says that the keeping would end; the erasure of data that
  the next instance lacks stays where it is, in the background after `start`.

## Not in this step
- An object in a logged graph. Rule L5 refuses it (stage 7, step 16).
- What names the data of a component across processes (`plan.md`, stage 7).
- The builder with an object (question 34 of `call-sites.md`, not answered by the owner).
- Orphan pruning (14b), the replay (14c), a change of a model, a header or a rules page (14d).
- By reading, no change is needed in `lib/src/graph/engine/` (with `controller/data_flow*`), `graph-flow/` or
  `graph-runner/`. If your work forces one, ask `main` first: other engineers work there. On
  `rt/` and `mgmt/request.rs`: the second step of the engine repairs changed them, and it is merged in your
  tree. Nobody else works there now.

## Files
`mgmt/{store, memory, journal, request}.rs`, `rt/{driver, serve, basis, prepare, handle, open_change}.rs`,
`lib/src/management.rs`, `status.rs`, `lib_core/api.rs`, `application/configuration.rs`, the docs, the tests.
`mgmt/pruning.rs` is the next step (14b): the owner of a component is recorded there after the reconcile, so
a component can write before; do not repair that here, and say in the report if it makes a test of yours
unsteady.

## Tests
Through the public API, in a new file under `lib/tests/management/`, with the helpers of `supplied.rs`. The
stores: `KeptStore` (`lib/tests/support/kept_store.rs`) instead of redb; it says that it is persistent and
outlives the instance. It has no `list_snapshots` and no `delete_snapshot`: add them. The memory store for the
same requests in an instance that never kept. RocksDB with `on_disk` (`stores.rs`) for data. A crash is a copy
of `KeptStore::stored()`, taken at that moment, in a new `KeptStore::of(..)`.
- `u7_keeping_ends_at_the_object`: accepted with the word, `email` runs, the status has the last revision on
  disk; a second object needs no word (rule 47, `keepingEndsAtTheFirstSuppliedObject`).
- `u7_the_store_keeps_the_point_before`: `stored()` is equal before the object and after a definition, a
  merge, a removal, a snapshot, a deletion and a shutdown (rule 48, `storeKeepsThePointBefore`).
- `u7_a_store_that_refuses_does_not_matter_after_the_point`: with `refuse_commits` later requests are accepted
  (rule 47).
- `u7_a_new_instance_starts_from_the_revision_before`: and it keeps again (rule 48, `newInstance`).
- `u7_a_crash_at_the_object_leaves_the_point_before`: the copy is taken just after the acceptance, with no
  shutdown (rule 48, `acceptedIsStoredInOneStep`).
- `u7_keeping_does_not_begin_again`: after the removal of `email` (rule 49).
- `u7_a_refused_object_does_not_end_the_keeping`: a fault, a wrong revision, an open change, a preview (rule
  47, `refusalsAndOperationsStoreNothing`).
- `u7_a_put_back_does_not_bring_the_keeping_back`: AoN; `watch()` tells the end of the keeping at the
  acceptance (rule 49, `putBack`).
- `u7_what_was_before_the_point_is_still_read`: entries, receipts, snapshots; a repeated definition and a
  repeated restore get their first receipt (rule 11, `aRequestIsAcceptedOnce`, `journalEntriesDoNotChange`).
- `u7_a_later_snapshot_is_in_memory_only`: it is restored here and is not there for the next instance (rule
  49, `snapshotsDoNotChange`).
- `u7_a_reader_of_the_configuration_gets_every_change`: over the point, no gap, no change twice (rule 49).
- `u7_data_of_a_component_that_was_not_kept_is_erased`: `audit`, added after the point, has data in `disk`;
  the next instance, once started, erases it (rule 49, `dataOnlyOfComponents`).
- `u7_a_component_of_the_store_keeps_its_data`: `big-orders` in the same run (rule 46,
  `onlyARemovedComponentLosesItsData`).
Two tests of today turn around: `u7_a_keeping_instance_refuses_it_until_the_keeping_can_end` (`supplied.rs`),
and the half with the word of `u7_a_keeping_instance_refuses_an_object_in_either_mode`
(`supplied_all_or_nothing.rs`). `u7_a_keeping_instance_refuses_it_without_the_word` and
`u7_the_builder_of_a_keeping_instance_refuses_an_object` stay.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s6-14a-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s6-14a/`. While you work use `cargo check --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Delete what loses its last user; add no `allow`.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --no-fail-fast`,
  `cargo clippy --locked -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph --all-targets -- -D warnings` (and once for `-p drasi-lib` with `--features otel-context`), `cargo fmt -p drasi-lib -p drasi-contracts -p drasi-scripted-components -p drasi-test-graph -- --check`,
  `cargo test --locked --doc -p drasi-lib -p drasi-contracts`, `python3 lib/spec/overhaul/rule_tests.py`,
  `python3 lib/spec/overhaul/page_examples.py --check`, `python3 lib/spec/conformance.py`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.
  The new tests 20 times in a row: `cargo nextest run --locked -p drasi-lib -E 'test(/u7_/)' --stress-count 20`.

## Report (final message, at most 30 lines)

First: the call site as it is now (the request with the word, what `status()` gives after it, what the preview gives). Then the order of what happens at the point, from the request to the answer, and why a crash at any moment leaves the revision before on disk. Then what you found for each of the three traps of "What is there". Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 180 minutes.
