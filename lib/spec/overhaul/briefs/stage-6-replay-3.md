# Brief: stage 6, the replay of the unit model, part 3: one test, and no more runs

STEP replay-3: the next process goes on from any write of the configuration store. The model gets no new runs.

## What a replay would show that no test shows today

**Little.** With an object of the program and with snapshots: nothing. The model has its instances `store` and
`snapshots` for ten situations that no other instance has (its witnesses), and each has its test. With a store that
outlives the process: one thing. About 60 tests begin a next process, each at a place that a person chose, and no test
takes every place.

| The situation | Its test today |
|---|---|
| An object of the program runs; the instance starts after one could not be built | `u7_a_supplied_object_runs_like_any_other`, `u7_a_failed_object_is_not_built_again` |
| A change after the keeping has ended; a snapshot then | `u7_the_store_keeps_the_point_before`, `u7_a_later_snapshot_is_in_memory_only` |
| A snapshot is applied; one is refused while an object is there | `u8_a_snapshot_is_taken_listed_restored_and_deleted`, `u8_no_snapshot_and_no_export_while_an_object_is_held` |
| A new instance keeps data, and erases data | `u7_a_component_of_the_store_keeps_its_data`, `u7_data_of_a_component_that_was_not_kept_is_erased` |
| A new instance puts an open change back; a shutdown leaves it open | `u5_a_new_process_puts_an_open_change_back`, `u5_a_shutdown_leaves_the_change_open_in_the_store` |

The mix adds little, because the graph's own steps, which parts 1 and 2 replay, are the same. And `newInstance` of the
model reads only what the store has (and the data on disk, which the scripted components do not keep). So the places
where a process can end are the *writes* of the store, three or four for a change, and one test takes them all. Runs
would cost more than 120 minutes, by my guess: they need a scripted object that the program can build, a request that
changes `orders` and brings an object at once (the API has none), and a new kind of cut in the driver.

The engineer of part 2 (`stage-6-replay-107.md`) does this step in the same `<checkout>`, with the rules of that brief
for commands, commits and stops. Task 1 shares no file with part 2, and task 2 comes after it. You may change
`lib/tests/support/kept_store.rs`, and in `lib/tests/management/` the files `open_change.rs`, `unit_replay.rs` and
`unit_replay/left_out.rs`. Written on 2027-01-01 by reading: nothing was run.

## Task 1: `u1_u5_the_next_process_goes_on_from_any_write`

It is in `open_change.rs`, with the change of that file: `big-orders` gets another setting, `audit` comes and `email`
goes.

- `KeptStore` gets one function, `after_each_write(told)`. It calls `told` with what the store has, after each `commit`,
  `complete_updates`, `end_change` and `set_switch` that it took, and before it answers.
- Each row of the first table is the whole life of a first process on a new store. For each write the test keeps what
  the store had and the number of calls so far (`Scripts::mark`).
- For each write, a next process on `KeptStore::of(..)` is built, started and settled. It has to be as the second table
  says.
- Then the same once more for each write of that next process: one that puts a change back has writes of its own.

| The change | The writes after the first definition (read, not run) |
|---|---|
| best effort | accepted; the update is done; the erase is done |
| best effort, and the new object of `big-orders` cannot be built | accepted; the erase is done; the update stays open |
| all-or-nothing | accepted; the apply begins; the end; the erase is done |
| all-or-nothing, and the `start` of `audit` fails | accepted; the apply begins; put back; what that asked is done |

| Read in the next process | What it has to be |
|---|---|
| The export | What the store had. When the change was open there: the definition of before the change. |
| The revision, the journal | Those of the store. When the change was open: one revision more, and its entry reverses the change with the reason `NewInstance`. |
| The graph | Each component of the configuration is Running, was built once, and has its setting. No other one is there, nothing needs fixing, and the status is Settled. |
| The store | No change is open, and no update and no directive is left. |
| The data | Who was started before the *following* write, because the process can end until then, and is not in the configuration: told to erase, before this write or by the next process. `orders` never is. |

A place that is red is a finding. Name the row, the write and what the store had. Do not repair DrasiLib: give that
place an ignored test of its own, so that the others stay checked.

## Task 2: the table of the actions stays true

In `left_out.rs`, `By::NoRunYet` ("part 3 of the replay") becomes `By::AnotherTest`: no run has the three actions of a
snapshot, and the tests above show them. The head of `unit_replay.rs` says in two lines why `store` and `snapshots` have
no runs.

## What is not in this step

Runs of `store` and `snapshots`; an object, a snapshot, a write that fails, or data on disk in the new test
(`begins_again.rs` and `erasures.rs` have that); a logged graph, whose crash at each write is in step 19 of stage 7.

## Done means

fmt; clippy of `drasi-lib` with `--all-targets -- -D warnings`; `python3 ci/check_code_names.py`; all tests of `-p
drasi-lib -p drasi-test-graph -E 'binary(management)'`; the new test 50 times with 16 at once (`repeat.py`); `python3
lib/spec/conformance.py` once, for part 2 and this part together. The new test can fail: it is red once while
`put_back_what_is_open` (`lib/src/management/runtime/open_change.rs`) gives back what it got. Take that out again. No
long runs.

60 minutes. Stop then and report where you are. The report: the writes of each row as the test saw them, each finding,
and one line for each thing that you left.

For the primary: in `plan.md`, stage 6, step 14c, "Part 3, after 14a: objects of the program" becomes "Part 3 has no
runs of its own: each situation of `store` and `snapshots` has a test, and one test takes the end of a process at every
write".
