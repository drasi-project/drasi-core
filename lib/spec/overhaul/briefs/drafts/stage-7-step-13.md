## What this step is
The graph of this brief is `orders -> big-orders -> email`, a logged graph with the store `disk`.
**Today** the runner writes every step to `disk`, and `Runner::new` refuses a log with writes. L4 is missing.
**The design.** After a crash the graph is as `disk` has it: an earlier moment of the whole graph, never a
half (L4). The models have one action for the end of a process: `crash` in `lcg.qnt` (with `awake`), and
`crash` in `graph_flow_logged.qnt` (with `statesAfterACrash`).
- No component has an object, and every node is Pending and is built again (LG4).
- A component that `disk` has goes on from its data (LG2; in `follow` a new object begins only when `keeps(c)`
  is false). One whose beginning `disk` does not have begins again, with the same epoch (LG4).
- A load that was cut begins again. The crash begins no new epoch, and a record that is made again has the id
  of the one that was lost (A16, C9). The Graph Time is not turned back (C8).
- An error of a reader is a part of its data: it is as `disk` has it, and the graph fails the component again
  when it is Running again (LG6, G9).
- Only a removal erases (LG3). The definition, what is to run and the switches come from the configuration and
  not from the log (LG5). A drain that was running is over (A13).
**This step** makes the runner begin from `disk`, and makes a run with a crash replay in a test. Step 16 calls
it from DrasiLib, step 18 gives the test graph `restart()`, and step 19 writes the crash tests.

## What is there
*The flow core, `graph-flow/src/`. Step 4 made the beginning from a store. Use it as it is.*
- `graph_flow.rs`, `GraphFlow::logged(graph, logging, &stored, graph_time, &in_graph)`: "every start of a
  process makes it with this one call". An empty store gives the graph at first, and any other gives what
  `GraphFlow::crash` gives. `behind()` names the components that the flow must follow first.
- `flow.rs`, `Flow::logged`: takes the later of `graph_time` and `Stored::graph_time`, and counts every change
  in the store as accepted. A component that the store has and `graph` lacks leaves with the first write. One
  whose inputs in the store are not those of `graph` begins again in that write.
- `world.rs`, `World::from_stored`: a store that is not a whole graph is refused (`FlowError::StoreFailed`).
- `graph-flow/tests/flow/logged_begins.rs` compares a new flow with one that crashed. Its header lists the
  allowed differences: one is that the writes of a new flow count from 1 again.
*The runner, `graph-runner/src/`.*
- `runner.rs`, `Runner::new`: not async, and it makes the flow with an EMPTY graph (`World::with_a_log`);
  `add` and `connect` bring the components later. Over a store with data, that would release every component
  in the first write. Every read of a `GraphLog` is async (`core-types/src/interface/graph_log.rs`); a page of
  `scan` can be short, and only an empty page is the end.
- `line.rs`, `line`: begins with `StoredForm::default()`, which is for an empty store.
- `stored_form.rs`: the half that reads is there, and only its own tests call it. `StoredGraph::read(rows)`
  takes the rows of `LogPart::Flow`. `StoredGraph::placed(&Names)` gives `Placed`: `stored`, `epochs`,
  `epochs_after`, `form`, and in `left_components` and `left_inputs` what the names lack.
- `stored_form/component.rs`: the rows of a component, by the first byte of the key: 0 state, 1 notice, 2 log
  of an OUT port of a source (`PortLog`), 3 position that the starting data has, by IN port, 4 kept error, by
  IN port. Nothing reads them, and `PortLog` (`world/load.rs`) has only `Serialize`.
- `world.rs`, `Node`: `state`, `notices`, `logs`, `has_up_to`, `lost_at_the_load`, `stored_error`,
  `owes_its_error` and `epochs_after` come from the store. The indexes stay in the log (`index.rs`).
- `world.rs`, `built`: `true` without an object before it is `RunnerError::NoDataToKeep`. `false` empties the
  component, ends its kept error and, when the flow has a beginning of it, erases it.
- `world/epochs.rs`: no runner calls `Epochs::from_stored`. `world/on_the_line.rs`: `With` has the session,
  the erasure and the data of ONE component for a write. `world/notices.rs`: a component with notices has a
  hidden sender with a place of its own.
- `shared.rs`, `Clock::new(start, outside)`: the clock of the system, a time that stands still, or the clock
  of the host. `World::ticked` (`world.rs`) begins at 0.
- `observed.rs`, `Observed`: one entry for each action of the flow, and none for a stored write, for
  "accepted" or for a crash. `Added` does not say that a component is a reaction. In `World::reports`, a
  report that waits can have put a write on the line, and `Observed::Changed` comes only at its end.
- `watch.rs`, `Watcher` and `Moment`: for metrics. `Observed` is for the replay (AGENTS.md).
*The tests, `graph-runner/tests/runner/`.*
- `observed.rs`, `replays`: takes each `Observed` again on a new memory `GraphFlow` and compares the ids after
  each, and at the end what each component does. No logged run is replayed.
- `logged.rs`, `Logged::opens_again`: `disk.restart()`, and the log is opened again. No second runner is made.
- The scripted store has the words: `crash_at_write`, `crash_after_write`, `hold_stored`, `restart`.

## Tasks
1. **A runner is made from the log and the whole graph at once**: every plan and every input is known before
   the flow is made. An empty log goes the same way. What `add` and `connect` refuse is refused here too. A
   refused beginning, or a log that cannot be read, has written nothing. `add` and `connect` stay for later
   changes. `LogHasWrites` goes. (Open point 1.)
2. **The names are whole before the first write**: each component of the plan, each hidden sender, and each
   component that only the store has. So the first write releases `audit`, which the plan no longer has, and
   erases its rows and indexes (LG3, LG5). `Epochs::left` hears of it, so its epochs never come again (C9).
3. **A component comes with its data and without an object.** Rows 0, 1 and 2 go into `state`, `notices` and
   `logs`, row 3 into `has_up_to`, and row 4 into `lost_at_the_load` and `stored_error`, with `owes_its_error`
   true. The state is whole in memory. A component that the store has as loading has no rows of its load and
   loads again (A16). One that the store lacks begins as a new one, with the switch of its plan and with an
   epoch that the store has not given (LG4, LG5, C9).
4. **The flow first follows what `behind()` names**, through the line like any other step (LG1).
5. **A component that begins again in the first write leaves no old row.** `big-orders` now reads `returns`
   and not `orders`: its state, notices, kept error and index are erased in that same write, and memory has
   none of them (A14, B6). Several can do so in this one write.
6. **`built` with `true` goes on from the data of the graph** (LG2), after a crash and also after
   `object_gone` in the same process. A component whose beginning the store lacks begins. The flow decides
   which. `false` keeps its meaning, and a memory graph still answers `NoDataToKeep`.
7. **An erase that was open can be repeated.** The caller names such a component. It is reported `NotInGraph`
   before anything else of it, and then it begins again.
8. **The ids go on.** `Epochs` comes from the store when the store has epochs, and not from the clock. A push
   of `orders` that `disk` did not have gets its old id again. A load gets a number that no load had (C9).
9. **The Graph Time is never earlier than the stored one** (C8), for all three clocks, and the clock that is
   followed stays the same. `ticked` begins at that time, so no join counts the time since 1970 as waited.
10. **The line goes on from the store**, with `Placed::form` and the numbers of the log.
11. **`Observed` has every action of a logged run**: a stored write, "accepted", and the beginning from a
    store with what a replay needs for it. `Added` says that a component is a reaction. A report that waits
    for the store is observed so that the replay makes the same writes in the same order.
12. **`replays` takes a logged run, over a crash too.** It keeps its own `Stored` with `Stored::apply`. The
    ids are right after each entry, and at the end the two flows stand at one place.
13. **The watcher is told the moment of a write**, after the lock is open, like every other `Moment`.
14. **The texts are true again**: `lib.rs` (the logged graph, the table of the calls), `LogOptions`,
    `Runner::new`, `built`, `error.rs`, and the line of `graph-runner/` in AGENTS.md. The two
    `expect(dead_code)` that name step 13 go (`lib.rs`, `world/epochs.rs`).

## Decided for you
From `lib/spec/overhaul/choices.md`, the choices marked "stage 7":
- Step 4: "A new process of a logged graph is the crash of the models". What a source was told "is not kept":
  it has pushed what the store has (L3). `born` "is not stored. It is read from what the store has".
- Step 4: "A reader whose inputs are not those of its stored data begins again", and what a source has taken
  from the outside stays (marked "For review").
- Step 4: an open erase is in the journal of DrasiLib, "the store gets no mark for 'erased'", and it is
  carried out again before an object is reported. "This is a duty of step 13."
- Step 9: "The store has a write when it says so". Step 10: the state is whole in memory, the indexes are in
  the store, and "The moment of a write comes with the events of step 13".
- Step 12: an error kept for a reader is a row of that reader. An error that a cut load found needs no row.

## Not in this step
- `lib/` (steps 14 to 16), the kit words (step 18), the crash tests of 7.4 (step 19), RocksDB, Garnet.
- Any change of a model, a property, a rule or of what the flow core decides. Stop and report instead.

## Tests
In a new file in `graph-runner/tests/runner/`, at `steps_behind` 0, 1 and 3 where the line matters.
`l1_a_runner_begins_with_an_empty_log_only` goes, with its line in `deleted-tests.tsv`.
- `l4_a_new_runner_goes_on_from_what_the_store_has`: state, index, notices and positions (L4).
- `l4_a_crash_at_each_write_leaves_an_earlier_moment`: never a half, and the new runner goes on (L4).
- `l4_a_log_that_cannot_be_read_is_refused_and_unchanged`: no write (L4).
- `lg4_each_component_is_built_again_and_goes_on`: `aNewObjectGoesOn`.
- `lg4_a_beginning_that_is_not_stored_is_made_again_with_its_epoch`: `theFlowHasTheBeginningOfEachObject`.
- `lg4_g10_a_reader_without_a_place_waits`: `aPlaceIsTakenOnlyWhenEachSenderHasAnObject`.
- `lg2_a_new_object_in_the_same_process_goes_on`: `object_gone`, then `built` with `true` (LG2).
- `lg3_lg5_what_the_plan_lacks_is_erased_by_the_first_write`: `aComponentThatLeftTheGraphHoldsNoPlace`.
- `lg4_lg5_what_the_store_lacks_begins_with_the_switch_of_its_plan`: LG5.
- `lg5_a13_a_switch_is_as_the_plan_says_and_a_drain_is_over`: `aComponentThatTheUserStoppedIsOff`.
- `lg3_an_open_erase_is_repeated`: nothing of the earlier life is left (LG3).
- `lg6_g9_a_stored_error_fails_the_first_start`: the second start ends it; `onlyARequestOfTheUserEndsAnError`.
- `g6_two_readers_with_other_inputs_leave_no_old_row`: both are erased in the one first write (G6, B6).
- `b4_a_reader_skips_what_its_starting_data_has_after_a_crash`: row 3 is used (B4).
- `c10_a_stored_notice_comes_once_after_a_crash`: also one that became due meanwhile (C10).
- `a16_c9_a_push_that_was_not_stored_gets_its_old_id`: A16.
- `a16_a_load_that_was_cut_begins_again`: `aLoadThatWasCutIsNotComplete`.
- `l3_no_accepted_push_is_taken_back`: `noAcceptedChangeIsTakenBack`, `aChangeIsAcceptedOnlyWhenDiskHasIt`.
- `c9_no_id_comes_twice_over_three_processes`: with a load, and a component that left and came back (C9).
- `c8_the_graph_time_is_never_before_the_stored_one`: each of the three clocks (C8).
- `l1_l3_l4_a_recorded_run_with_a_crash_replays`: stored, accepted and the beginning all occur (L1, L3, L4).

## Open points for main
1. *The form of the call.* No page shows it. (a) One async call with the log, the plans and the inputs, for
   both kinds of graph; (b) that call for a logged graph, and `Runner::new` stays for a memory graph.
2. *Ports that changed while the process was down.* With a new OUT port, `from_stored` finds no buffer for it
   and refuses the WHOLE graph. The rows of an OUT port that went are in `left_components`, and nothing
   deletes them. (a) Refuse the plan by name; (b) begin the component again. plan.md, item 4, has it as open.
3. *Another buffer size, another `stepsBehind`, a rename.* All open in plan.md, item 4. The flow keeps the
   stored size, so a new size in the plan has no effect. The store has no `stepsBehind` and no name. (a) Leave
   it so; (b) refuse or apply the new size.
4. *Removed and added again under its id while the store has its row.* Only the journal of DrasiLib knows, and
   `lib/` is not in this step. Is task 7 all of the "duty of step 13"?
5. *"Replays on `graph_flow_logged.qnt`".* `replays` uses the Rust flow core and not the `.qnt` file. I found
   no script that turns a recorded run into a run of a model; plan.md 5.3 C and 5.6 want one (`quint test`).
   The draft asks for the flow core only, "as the tests replay a memory run today".
6. *The replay at a crash.* (a) `GraphFlow::crash` on the same flow: the action of the model, but its places
   stay and its write numbers go on; (b) a new `GraphFlow::logged`: what the runner did.
7. *Which record hears what.* Your task has "the events that the watcher is told"; AGENTS.md keeps the watcher
   and the replay apart. The draft puts all three in `Observed`, and only the write in `Moment` too.
8. *C8 over a process is weak.* The stored time is `now` of the flow. It moves by one when a component ceases
   or drains, and `Flow::tick_by` does not move it. The runner tells others `World::ticked`. So with a clock
   set back, a new process can tell an earlier time. (a) Accept it; (b) store the told time.
9. *LG6 against the code.* `World::object_gone` forgets a kept error ("G5: the error of the component goes
   with its object"), and the next write for the component deletes its row. LG6: "a new object does not end
   it". Is it a defect to repair here? Task 6 meets it.
10. *`Node::has_run`* decides which new plan is refused (`world/replan.rs`). No source gives it in a new
    process. (a) True when the store has a beginning of the component; (b) false until it runs.
11. *An old lost place.* No source says whether a new process tells `Event::LostItsPlace` and
    `Moment::PlaceLost` again.
12. *The survey against today.* `Logged::first` and `FlowError::StoreIsNotEmpty` (2.5) are gone, and points
    5.4, 5.5 and 5.8 are answered in choices.md (step 4). The brief of step 12 leaves "a crash inside one
    runner" to this step; by the choices a crash is a new process.
