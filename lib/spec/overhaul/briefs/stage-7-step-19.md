# Stage 7, step 19: the rules and the crashes of a logged graph, as a host sees them

STEP 7-19: tests only. It comes after step 18 (`.logged()` and `restart()` of the kit, and the open door). What asks for
`status().steps_behind` or for a store that fails waits for 16c-2.
The plan says that these tests are the gate of stage 7, because `rule_tests.py` counts names and the flow core has a
name for nearly every rule already.

You work in `<checkout>`, which the primary names, with his environment file, as the only writer there. You commit
nothing: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`. Every cargo command and every loop
of runs goes through `python3 lib/spec/overhaul/timed.py --label <label> -- <command>`, one cargo command at a time.
Written on 2027-01-01 by reading: nothing was run, and the kit was read as a draft (line E).

**Read first:** the rules L1 to L6, LG1 to LG6 and A16 (`lib/spec/rules/computation-graph.md`); `lib/spec/AGENTS.md`,
"Integrity"; `plan.md`, stage 7, 7.4; the page `call-sites.md`, 2.2; the stories 7 to 10 and 16
(`lib/spec/background/tutorial-stories.md`).

## What is missing

Each rule has tests in the flow core and in the runner. This is what there is above the runner (the names were looked
for on 2027-01-01, 16:08):

| Rule | In the engine, from inside the crate | Through the public API |
|---|---|---|
| L1, L2, L4, LG5 | yes | L2, L4 and LG5: the kit's own tests (`components/test-graph/tests/test_graph/logged.rs`) |
| L5 | `l5_a_logged_graph_refuses_an_object` (16c-1) | the same test: it asks the builder and `DrasiLib` |
| LG1, LG2, LG3, LG4 | yes | none |
| L3 | one look at `email` in the test of L2 | none |
| L6, LG6 | none | none |

## The tasks, in this order

1. **One new test program, `components/test-graph/tests/logged/`**, with `main.rs` and the three files below. It stands
   beside the kit, because `drasi-lib` does not have the kit as a dependency. It uses `TestGraph`, its scripts and
   `graph.core()`, and nothing else. One graph for all: `orders` -> `big-orders` -> `email` on the scripted `disk`.
   `big-orders` counts the orders in its state and sends the count (`Keep::Count`). One test for one line of the tables:
   what the kit's own tests show is not written again, and the details of a rule stay in the engine's tests
   (`controller/tests/logged/`).
2. **`edges.rs`: the edges and the line.**
3. **`states.rs`: the states and the removal.**
4. **`crash_runs.rs`: the process ends at each write of one script, and after each.** The script: two orders; `audit` is
   added, and loads from the present state of `big-orders`; `big-orders` is stopped and started; it gets new settings
   that keep its data; one order; `audit` is removed; `email` is switched off and on. First the script runs without a
   crash, and `disk.writes()` says how many writes it has. Then for each write `n` it runs again with
   `crash_at_write(n)`, and again with `crash_after_write(n)`, at 0 and at 3 steps behind. At 3, `hold_stored` is set
   before the line of the script that has this write, so the crash also takes back what was not stored before it. Then
   `graph.restart()`, and the rest of the script. Checked each time, with the number of the write in the message:
   - *No half* (L1, L4): `email` has the counts 1, 2, 3 in order. None is missing, and none comes with another order. A
     record may come a second time, with the same ID, only when the step of `email` with it was not stored: at most one
     at 0 steps behind, and at most three at 3.
   - *The edges hold* (L3, A16): each order that was accepted is counted. An order whose push failed is counted once or
     not at all. The records after the crash have the epoch from before it, and their numbers go on.
   - *The definition holds* (LG4, LG5): the components, which of them are to run, and the switch are as the last
     accepted request says. Each that is to run is Running, and `needs_fixing` is empty.
   - *The end is the same* as that of the run without a crash, for all that does not depend on an order that was not
     accepted.
5. **The stories** (`lib/tests/management/stories/`). Take `#[ignore]` from three tests, and let each of the numbered
   points below have its assertion.

| Point | Test | What to assert |
|---|---|---|
| 8.1 to 8.5 | `story_8_a_row_that_came_while_the_server_was_down` | 3 to 5 are there. Add 1: `status().steps_behind` is Some(0) at rest. Add 2: each object was disposed. |
| 9.1, 9.2 | `story_9_a_room_is_fixed_while_the_server_is_down` | Both are there |
| story 10 | `story_10_a_timer_is_pending_while_the_server_is_down` | It has no numbered point |
| 16.4 | `story_16_a_query_is_stopped_for_too_long` | The same script for a memory graph and for a logged one |
| story 7 | `story_7_the_whole_graph_moves_to_disk` | It stays ignored, with the true reason: a running graph does not change its kind (pick 4; question 2 of the page) |

## The tests of `edges.rs` and `states.rs`

| Test | What it shows |
|---|---|
| `l1_l2_the_graph_is_no_more_than_steps_behind_ahead` | `stepsBehind: 2` and `hold_stored`: `status()` says 2 and never more, and the next step waits. After the release all go on, and it says 0. |
| `l2_at_zero_each_step_is_stored_as_it_happens` | `hold_write`: `big-orders` does not get the order before the store has it |
| `l3_a_push_is_accepted_only_when_disk_has_it` | `stepsBehind: 2` and `hold_stored`: `big-orders` has the order, and the source has no answer yet. A write that fails is `PushError::Store`. |
| `l3_a_reaction_gets_a_record_only_when_disk_has_it` | The same: the count is made, and `email` has nothing |
| `l6_a_full_buffer_waits_for_disk_before_it_drops` | `stepsBehind: 10`, room for two at `orders`, `big-orders` held in its step, and `hold_stored`: the third push waits, and nobody has failed. After the release `big-orders` is Failed, as too slow (G9). |
| `lg1_a_stop_goes_onto_the_line_before_every_later_step` | `hold_write` at 0 steps behind: `email` is stopped, and then an order is sent. After the release `big-orders` counts the order, and `email` has not got it. |
| `lg2_a_new_object_goes_on_with_the_data` | New settings that lose nothing, and a retry after a failed step: the count, the epoch and the places of the readers go on, also over a restart |
| `lg3_only_a_removal_erases` | `big-orders` is removed and added again: it counts from 1 in a new epoch, also with a restart in between. A stop and a start erase nothing. |
| `lg4_a_crash_ends_every_failure_on_record` | `email` had failed in its `start`, and `audit` waits for its second try. After the restart both are Running. |
| `lg5_an_accepted_request_holds_over_a_crash` | The process ends before the store has a write of it: an addition, a removal, a stop, a switch that is off |
| `lg6_a_reader_that_lost_its_place_is_failed_again` | `email` is too slow. After a restart, and with a new object, it is Failed again with the same cause. A start by a person ends it, and so does a removal. |

## Not in this step

- The replay of recorded runs on `graph_flow_logged.qnt`, the benchmarks, the headers of the models, and what is left of
  the older durability: step 20.
- A15: the runner has eight tests of it, and the gate asks for L and LG. A store that fails: 16c-2. Random runs of a
  logged graph: one line for `later.md`. A process that really ends, with its configuration on disk: stage 10.

## Done means

- All tests of `-p drasi-test-graph -p drasi-lib` pass. Each new one passes 50 times with 16 at once (`repeat.py`), the
  crash runs 5 times; they take less than 60 seconds.
- `python3 lib/spec/overhaul/rule_tests.py --check --groups L,LG` ends with 0, and the report names the public test of
  each of the twelve rules.
- fmt; clippy of both crates with `--all-targets -- -D warnings`; `python3 ci/check_code_names.py`.

**A test that finds a fault of the engine** is not made softer, and the engine is not repaired here. Make its script as
short as you can, keep it with `#[ignore = "..."]` and the fault in words, and go on with the next test. The primary
decides.

150 minutes, then stop and report: the tests by rule, how many writes the script of task 4 has and how many runs that
makes, each ignored test with its cause, and each choice that the brief did not make.
