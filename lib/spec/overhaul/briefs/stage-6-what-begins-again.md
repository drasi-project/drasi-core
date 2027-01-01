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
One cargo command at a time, and only with the packages `-p drasi-lib -p drasi-test-graph`, narrowed with `-E`.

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

A component whose data on disk is not from the settings that the new process has for it begins again at its first build:
its indexes and its state are emptied before anybody reads them (G6, rule 56). A component whose settings did not change
keeps its data and goes on. An emptying that a crash cuts is done again by the next process.

## Tasks

1. **The record has the revision.** The owner record of a store has for each component the revision at which the settings
   that made its data last changed. It is written with the owner, before a component with the new settings can write (the
   two places of `have_the_owners`). A change that keeps the data of a component leaves its revision as it is: decide from
   the plan of the update (`Loss`), and not from any difference of the entry. A record of the older form is read: an
   owner without a revision counts as made by the stored configuration. The stored form gets a version, so that the next
   change of it is easy.
2. **A new instance compares.** For each component of its configuration: when the revision on record is later than the
   revision of the stored configuration, the component begins again at its first build. After that the record gets the
   revision of now, because the next instance gives the numbers after the stored one a second time. The order has to
   survive a crash at each point: between the emptying and the record, and between the record and the first write.
3. **9c.** A component whose update was accepted, loses its data, and is not complete begins again at its first build in the
   same way, for a best-effort update and for a put-back. The journal says which (`AcceptedComponentUpdate`). Take the
   `#[ignore]` off the test.
4. **The way into the graph.** Use what the graph has for a component that begins again (the word `begin_again`, or the mark
   in the mailbox), and no second way. Look at a component that waits at the start (its plugin or its store is away): the
   mark must last until its first build, also when that comes after other changes.
5. **Two points of step B.** The limit of 5 seconds for the write of the record: its warning names the store, and one
   store that hangs does not delay the record in the others.

Not in it: a logged graph (`kind: logged` is refused for a host; there the log has the data, and stage 7 comes to it);
isolation groups, when the record does not reach them today: then say what a child instance does.

You may change: `lib/src/management/pruning.rs` and `pruning/tests.rs`, `lib/src/graph/component_stores.rs`, tests under
`lib/src/management/runtime/tests/` and `lib/tests/management/`, the lines of `lib/AGENTS.md` that your change makes untrue,
and a few lines in `runtime/{driver, update_planning, handle}.rs`, `runtime/open_change/steps.rs` and one file of the
controller (name each). Never a model or a rules page, and no new public name.

## Tests

Through the public API with a configuration store that outlives the instance and RocksDB for the data (`KeptStore`,
`on_disk` and `Told` in `lib/tests/management/keeping_ends.rs`), each failing before your change:

- `u7_a_component_whose_stored_settings_are_older_begins_again`, with a third instance that keeps the data of the second;
- `u7_a_component_with_unchanged_settings_keeps_its_data`, also when another component of the same store begins again, and
  when its entry changed in a way that keeps its data;
- `u7_a_crash_before_the_record_empties_once_more`, for each of the points of task 2;
- the ignored test, and the same for a best-effort update;
- a component that waits at the start and is built later;
- beside the code: a record of the older form; a store that hangs beside one that answers.

## Done means

| Label | Command | Must say |
|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings` | no warning |
| `conformance` | `python3 lib/spec/conformance.py` (it runs all tests of both crates) | passed, 0 known differences, 0 not allowed |
| `new-tests` | each new or changed test 200 times with 16 at once (`repeat.py`) | 0 failed |

Stop and report when you meet a choice that the rules do not settle or a test that you would have to weaken. Stop after
120 minutes of wall time and report where you are. The report: what changed, each place where the record is written and why
the order is right at a crash, the summary lines, what each new test said before, what no test sees, and what you found and
did not repair.
