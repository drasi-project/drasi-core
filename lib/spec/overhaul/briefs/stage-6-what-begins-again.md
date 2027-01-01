# Stage 6, the management, step C, part 1: a new process empties what its configuration did not make

STEP 6-C1: when the data of a component on disk is from settings that the configuration of a new process does not have,
the component begins again there, and nothing of that data is read.

It is the first part of step C of `drafts/stage-6-management-repairs.md` (tasks 13 to 15, and two points that step B left).
Where the two differ, this brief counts. The rest of step C (15b, 15c, D7) is not in it. It comes before the parts 3 and 4 of
stage 7, step 16b.

You work in `<checkout>`, which the primary names, with the environment file that he names. You are the only writer
there. Nothing is committed by you: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`, and
leave every change that is not yours. **Other steps run at the same time in other copies, and the texts are merged
later.** They change `controller/event_loop.rs`, `open_change.rs`, `switch.rs`, `staged.rs`, `launch.rs`, `data_flow.rs`,
`reconcile/`, and `driver.rs` and `update_planning.rs` of the management. In these files change only the lines that your
tasks need, and move and rename nothing. `pruning.rs` and its tests are yours.

Run every cargo command and every loop of runs through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`.
One cargo command at a time, no `nice`, and only with the packages `-p drasi-lib -p drasi-test-graph`, narrowed with `-E`.

## Read first

- `lib/spec/AGENTS.md`, all of it; `lib/AGENTS.md`, the bullets on orphan pruning, updates and the store of a component.
- The rules G6, P10 and B7 in `lib/spec/rules/computation-graph.md`; the rules 5, 12, 46 to 50 and 56 in
  `lib/spec/rules/drasilib-as-a-unit.md`.
- `lib/spec/overhaul/choices.md`: "The keeping ends at an object of the program (stage 6, step 14)", picks 3 to 5; "The
  repairs in the management and the owner records", picks 4 to 6; "The owner of a component's data is recorded before the
  component can write", all of it.
- `lib/src/management/pruning.rs`, whole; `have_the_owners` and its two callers (`runtime/driver.rs`,
  `runtime/open_change/steps.rs`); `begin_again` of a request, from `management/request.rs` to `DirectiveAction::BeginAgain`
  and what the graph makes of it; `ComponentStore::open` and `close` (`lib/src/graph/component_stores.rs`), and
  `begins_again` in `controller/data_flow.rs`.

The example: `orders` -> `big-orders` -> `email`. `big-orders` keeps its index and its state in the store `disk`, which
outlives the process. The instance keeps its configuration on disk too.

## Two ways in which wrong data is read today

1. *The keeping has ended.* The configuration on disk has revision 4. The program adds its own object of `email` with
   `.ending_persistence()`: revision 5 is only in memory. Then a host changes a setting of `big-orders` that loses its
   data, revision 6, also only in memory. `big-orders` begins again and writes into `disk`. The process ends. The next one
   starts with revision 4, where `big-orders` has its older settings, and it goes on with data that other settings made.
2. *The process ends before the update* (9c). A change that loses the data of `big-orders` is accepted, and the process
   ends before the new object is built (best effort), or while the change is put back (all-or-nothing). The next process
   builds `big-orders` from its settings and opens its data of before. The test
   `u5_a_new_process_empties_the_store_of_a_component_that_begins_again` (`runtime/tests/open_change/applied.rs`) is
   ignored for it.

## The rule

A component whose data on disk is not from the settings and inputs that the new process has for it begins again at its
first build: its indexes and its state are emptied before anybody reads them (G6, rule 56). A component whose settings did
not change, or changed in a way that keeps its data, goes on with it. An emptying that a crash cuts is done again.

## The form

**The store says with which settings the data was made, and whoever opens it for an object compares.**

- *One record for each component, beside its data*, in every store that outlives the process: the entry of the component as
  the configuration store writes it (the kind, the settings with a reference in place of each secret, the resources), its
  inputs, and the version of this form. It has the ID of the component in its key, so two components never write the same
  record.
- *One place.* Every object gets its store in `open_store` (`lib/src/graph/component_type.rs`). Before the store opens, this
  place reads the record and asks the planner's own question (`plan_by_loss`) for the change from the entry on record to the
  entry of the object. Nothing lost, or only the object: the data stays. The data lost, no record, a record of another
  version, or no answer from the type: the data of the component in this store is emptied.
- *The order.* The record goes first, then the data, then the new record is written, and then the store opens. So there is
  never a record beside data that other settings made. A crash at any point leaves no record, or a right one.
- *When the running object takes new settings* and keeps its data, the record gets them after it has taken them.
- *The store cannot read or write the record:* then the object is not built, as when the store does not open today, and the
  cause names the store.
- *Two cases where the settings are the same and the data must go all the same.* (a) The word `begin_again`, for a component
  that waits and has no object. (b) A component comes back to a place that it had left: to a store that it used before
  another one, or to the graph, when its removal could not erase (a snapshot brings it back with its ID). The record must be
  gone then. Say in the plan for each who takes it away, and what holds when the store is not there at that moment: the
  journal has the change as open until the record is gone, or the opening knows it from there.

An earlier form was built and not accepted (2027-01-01). It kept the revision of the last change in the owner record, with a
mark for who has to begin again. Its review found five ways in which a component still read wrong data or lost good data,
each because the record said what had happened and not what is there: another input is no change of the entry; an update was
complete before its store had the mark; an ID that came back kept its data; a try to open counted as opened; and a change
and the change back emptied good data. In a model with up to eight events that form was wrong 1,949 times, and this one never.

## Tasks

1. **First a plan** (at most 30 minutes, reading only), with your questions, each with your pick:
   - the record, its key and its place; what of the present code goes;
   - *can the owner record go too?* When each component has a record of its own, the clean-up of orphans can read from these
     who has data in the store. Then nothing has to be written before a change (`have_the_owners`), and no pass waits 5
     seconds for a store that hangs. Say what is left of it (the owners that are no components), and whether both forms
     together are simpler than one;
   - the two cases above;
   - what a child instance of an isolation group does, and a configuration in memory;
   - what the logged graph will need: there one store has the data of all components (L1), and stage 7, step 16b asks the same
     question at its start.
2. **Tests first**, those below. Then the form.
3. **No answer counts as lost.** Where the planner gets no answer, because the plugin is not installed, it says "loses
   nothing" today (`update_planning.rs`, about 1090). By G6 a new object begins again in every case in which the component
   has not said that it keeps its data.
4. **What the change makes unnecessary goes**, with its tests and its sentences in `lib/AGENTS.md`.

Not in it: a logged graph (`kind: logged` is refused for a host).

You may change: `lib/src/management/pruning.rs` and `pruning/`, `lib/src/graph/{component_stores, component_type}.rs`, tests
under `lib/src/management/runtime/tests/` and `lib/tests/management/`, the lines of `lib/AGENTS.md` that your change makes
untrue, and a few lines in `runtime/{driver, update_planning, handle}.rs`, `runtime/open_change/steps.rs` and the controller
(name each file). Never a model or a rules page, and no new public name.

## Tests

Through the public API with a configuration store that outlives the instance and RocksDB for the data (`KeptStore`,
`on_disk` and `Told` in `lib/tests/management/keeping_ends.rs`), each failing before your change, or the report says why not:

- `u7_a_component_whose_stored_settings_are_older_begins_again`, with a third instance that keeps the data of the second;
- `u7_a_component_with_unchanged_settings_keeps_its_data`, also when another component of the same store begins again, when
  its entry changed in a way that keeps its data, and when it changed and changed back before it was built;
- another input in memory only, and another input when the process ends before the new object is there;
- a store that is down when the change comes, and there in the next process;
- a component that is removed while it has no object, and that a snapshot brings back;
- a component that goes to another store and comes back to the first;
- `begin_again` of a component that waits;
- a crash between each two writes of the order above, with a store that refuses at that point;
- the ignored test, and the same for a best-effort update;
- a store that hangs: nothing that does not use it waits, and its users have their cause.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `conformance` | `python3 lib/spec/conformance.py` (it runs all tests of both crates) | passed, 0 known differences, 0 not allowed |
| `new-tests` | each new or changed test 200 times with 16 at once (`repeat.py`) | 0 failed |

Stop and report when you meet a choice that the rules do not settle or a test that you would have to weaken. Stop after
150 minutes of work and report where you are. The report: what changed, each place where the record is written and why
the order is right at a crash, the summary lines, what each new test said before, what no test sees, and what you found and
did not repair.
