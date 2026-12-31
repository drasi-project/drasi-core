# Stage 6, step 14: the keeping of the configuration ends at an object of the program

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
core.status().persistence        // no longer kept; the last revision on disk is 4 (open point 1)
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
- **The next steps** (proposed cut, see "Size and cut"): 14b, the data that a next instance must erase; 14c,
  the replay of 6.7; 14d, the headers of the three models.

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
   of a snapshot, no request ID, no new value of a reference. For completions see open point 2. The session on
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
   the keeping has ended, and the last revision on disk (rule 49). It never changes back.
9. **A new instance on the same store** starts from revision 4, has no `email`, no later entry and no later
   snapshot, and keeps again (`newInstance`).
10. **The texts are true**: the docs of `ending_persistence`, `WouldEndPersistence`, `Persistence`,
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

## Not in this step
- An object in a logged graph. Rule L5 refuses it (stage 7, step 16).
- What names the data of a component across processes (`plan.md`, stage 7).
- The builder with an object (question 34 of `call-sites.md`, not answered by the owner).
- Orphan pruning (14b), the replay (14c), a change of a model, a header or a rules page (14d).
- By reading, no change is needed in `lib/src/graph/engine/` (with `controller/data_flow*`), `graph-flow/` or
  `graph-runner/`. If your work forces one, ask `main` first: other engineers work there. The engineer of
  `rt/` and `mgmt/request.rs` may still be at work: [main: name the step and the state of the tree here].

## Size and cut
14a: files `mgmt/{store, memory, journal, request}.rs`, `rt/{driver, serve, basis, prepare, handle,
open_change}.rs`, `lib/src/management.rs`, `status.rs`, `api.rs`, `application/configuration.rs`, docs, tests.
One engineer, 2 to 4 hours, if open points 1 and 2 are answered before. That is an estimate from reading.
- **14b**, `mgmt/pruning.rs`: the owner of a component is recorded before the component can write (open point
  3). Small, after 14a. The test of the erasure can be in 14a.
- **14c**, the replay of 6.7: Quint writes runs of `drasilib_unit.qnt`; a Rust driver makes each action
  through the public API with the kit and compares the state after each step. It needs all other steps. Its
  own step: `graph-flow/tests/runs/make_runs.py` shows the form, but nothing maps this model to the API yet.
- **14d**, the headers: no code. It needs the owner's yes for each sentence (open point 9).
  `plan.md` (stage 6, item 4) calls this step 14b: main names the steps.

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

## Open points for main
1. **The shape of what a host reads.** (A) `Persistence::Ended { last_on_disk }`, as the survey proposes. (B)
   the last revision on disk also while it keeps. The page says only that the status "also has" it.
2. **An update accepted before the point that completes after it.** (A) Write its completion to the disk; the
   revision stays. (B) Write nothing; the next instance does it again, and a `begin_again` could lose data a
   second time. (C) End the keeping only when none is pending. Rule 48 says "as it was just before". The model
   has no such mark.
3. **Data that the next instance cannot find.** `record_changes` (`pruning.rs`) records an owner after the
   reconcile, so a component can write before. A crash there leaves data that no later instance erases. A
   store declared only after the point is unknown to the next instance. Rule 49 says that it erases. (A)
   Record first (14b). (B) Accept the gap and write it down. For the unknown store no source has an answer.
4. **When the erasure happens.** The model erases at `newInstance`. The code does it in the background after
   `start`, not at the build. (A) That is enough. (B) Before the first component starts.
5. **Data of `big-orders` whose settings changed only in memory.** The next instance has the old settings over
   data made with the newer ones. I found no check of this in `lib/src`. The model keeps the data and does not
   model its content. (A) Keep it. (B) Make the component begin again.
6. **The disk cannot be read after the point.** Older receipts are only there. (A) The look-up answers with
   the error. (B) They are all read at the point; the trait has no call that lists them. No source decides.
7. **How long the journal stays readable.** `MemoryConfigStore` keeps 1,024 entries, a store on disk has its
   own limit. The model has an entry for each revision. Which limit counts after the point?
8. **Two small questions of form.** `ApplyOptions` has no field for the word, but the page calls it "The same
   choices as one value". And does a preview with the word say that the keeping would end? Not decided.
9. **Sentences that are no longer true.** Each needs the owner's yes; nothing is changed here.
   - `drasilib_unit.qnt`, "What DrasiLib has today": `create_components`, `snapshot_desired_configuration` and
     `restore_configuration_snapshot` are gone; `is_running` is no function of DrasiLib.
   - `drasilib_unit.qnt`, "Where DrasiLib differs today": "Every change is best effort" (steps 9b, 10); "A
     node holds one object" (steps 5, 6); a change of a component with an update that is not complete is
     refused (step 4, `plan.md` already plans it for "14b"); a snapshot is not exported (`export_snapshot` is
     there); an instance that keeps refuses an object (true until 14a).
   - `unit_change.qnt`: "today a node holds one object, and every change is best effort."
   - `unit_flow.qnt`: "no code follows `mcg.qnt` yet". `graph-flow` replays runs of `mcg` and `unit_flow`; I
     did not check how far DrasiLib uses it.
   - Rule 31: "Today an instance that keeps its configuration on disk refuses a supplied object".
10. **The owner's words of this rule are not in `decisions.md`.** Only rules 45 to 49 hold them. Add a line?
11. **`choices.md`, step 11b, pick 4** says that no instance of the unit model has AoN with an object.
    `drasilib_unit_store` allows "allOrNothing" and "provide" together.
12. **The survey is older than the code.** It gives 14a only `rt/handle.rs` in `rt/`, but `driver`, `serve`,
    `basis` and `open_change` hold the session or the flag too. `pending_bindings` and `prepare_bound_batch`
    are gone, and the `HoldsSuppliedObject` refusals are there already. Its 14b is my 14c and 14d.
