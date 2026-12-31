# Stage 7, step 13: a runner of a logged graph begins from its store

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vp/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb`.
Four engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=6 NEXTEST_TEST_THREADS=6` (your share of the machine for builds and tests), and
`export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0`.
Your name for messages and labels is `s7-13`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- Engineers of stage 6 (`s6-6b`, `g10c`) work in `lib/`. You change nothing in `lib/`: it fills `Options`
  with `..Options::default()`, so it compiles without `log`.
- One engineer (`r82`) writes new test files under `components/test-graph/tests/random_runs/`. Not yours.
- Nobody else writes in `graph-runner/`, `graph-flow/` or `components/scripted/` now. Later an engineer of
  stage 6 may add one new file `graph-runner/src/world/exchange.rs`, two functions to `runner.rs` and one
  function to `graph-flow/src/graph_flow.rs`. In `graph-flow/src/` you make only the change of task 5b.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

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

1. **A runner of a logged graph is made from the log and the whole graph at once**, by ONE new async call:
   every plan and every input is known before the flow is made. An empty log goes the same way. What `add`
   and `connect` refuse is refused here too. A refused beginning, or a log that cannot be read, has written
   nothing. `add` and `connect` stay for later changes. `LogHasWrites` goes. The log is an argument of this
   call and `Options` loses `log`: so `Runner::new` is the runner of a memory graph, begins empty as today,
   and cannot be given a log. Each kind of graph has one way to begin, and the wrong pair cannot be written.
   Write the call site first, as DrasiLib will write it in step 16, and put it at the top of your report.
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
5b. **Ports that changed while the process was down: the same rule.** Today a plan with a new OUT port makes
   `World::from_stored` refuse the WHOLE graph, and the rows of an OUT port that went stay for ever. After
   this task a component whose OUT ports or inputs in the plan are not those of its stored data begins again
   in the first write, and every row of it goes in that write, the rows of a port that went too. Its readers
   restart completely, as G6 says for any component that begins again: check that the flow does that here.
   This is the ONE change that you make in `graph-flow/src/`: it takes the branch that a change of the inputs
   takes today (`Flow::logged`), for the OUT ports too, with a test beside the others in
   `graph-flow/tests/flow/logged_begins.rs`. If it needs more than that branch (more than about 60 lines in
   `graph-flow/src/`), stop this task: make the refusal name the component and the port, and report.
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
12. **`replays` takes a logged run, over a crash too.** It keeps its own `Stored` with `Stored::apply`. At
    the entry of a beginning it makes a new `GraphFlow::logged` from that `Stored`, as the runner did. The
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
- **Your copy has rule G10 and step 12.** After a crash a reader that has its place on `disk` keeps it, and
  one that has none waits until each of its senders is built again (`World::takes_its_place`,
  `NotYet::SenderHasNoObject`). A component that the store has as loading has no rows of its load and loads
  again; the phase "loading" reaches the store only with the next write of anyone.
- **An open erase: task 7 is all of the runner's part.** Which erase was open is in the journal of DrasiLib
  (step 16). The runner only takes the names from the caller with the beginning.
- **Another size of a buffer in the plan is applied** (S8, S9; `resize` is an action of the logged model): when
  the size that the plan gives an OUT port is not the stored one, the runner resizes it with the `resize` of
  the flow, through the line, as a step right after the beginning. The plan is never silently ignored.
- **`stepsBehind` is an option of the process**, not data: the new process uses its own. **A rename** is a
  matter of the ids, which the caller gives: a component under a new id is a new one, and the old one left.
- **The replay is on the Rust flow core**, as for a memory run. The tests of `graph-flow/` hold the flow core
  to the recorded runs of the models: that is the other half of the chain. Write no tool that reads a `.qnt`.
- **Which record hears what**: `Observed` gets the stored write, "accepted" and the beginning; `Moment` gets
  the write only (task 13). No metric is fed from `Observed`.
- **The Graph Time over a process (C8): as the flow core has it.** The new process begins at the later of
  its clock and `Stored::graph_time`. That stored time moves when a component ceases or drains: those are
  the times that a stored step depends on. With a system clock that was set back while the process was
  down, the new process can tell an earlier time than the old one told a host. That is accepted: store no
  time of your own. Say in the report what you saw of it.
- **LG6 against the code is a defect, and you repair it**: in a logged graph `World::object_gone` keeps the
  error of the component and its row, because the error is a part of its data: "a new object does not end
  it, a removal does". In a memory graph the error goes with the object, as today (G5).
- **A memory graph gets the same word later, not in this step.** An engineer found that the controller does
  not tell the runner when an object goes and its data stays in a MEMORY graph (a planned change whose
  component keeps its data, G6, with the old object disposed before the new one is built): the runner then
  counts a sender without an object as one that has an object, against G10. The repair is a step after
  yours. Build task 6 so that the one place that decides "the object is gone and the data stays" can serve
  a memory graph too, and say in the report where that place is. Change nothing for it in `lib/`.
- **`Node::has_run` in a new process** is true when the store has a beginning of the component: it holds
  data, so a plan with another flow side is refused for it as it was before the crash.
- **A lost place is told once, when it happens.** A new process tells no `Event::LostItsPlace` and no
  `Moment::PlaceLost` for an error that the store has. The start that the stored error answers is told as
  it is told in one process: the component fails with the kept error, and no "ready" comes before it.
- The survey (`.overhaul/surveys/stage-7.md`) is behind the code: `Logged::first` and
  `FlowError::StoreIsNotEmpty` are gone, and its points 5.4, 5.5 and 5.8 are answered in `choices.md`. A
  crash is a new process: a new runner over the same log. There is no crash inside one runner.

## Not in this step

- `lib/` (steps 14 to 16), the kit words (step 18), the crash tests of 7.4 (step 19), RocksDB, Garnet.
- Any change of a model, a property or a rule, and any change of what the flow core decides other than
  task 5b. Stop and report instead.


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
  No `Event::LostItsPlace` and no `Moment::PlaceLost` is told for it in the new process.
- `lg6_a_kept_error_outlives_a_new_object`: `object_gone`, then `built` with `true`: the start fails with the
  kept error (LG6). In a memory graph the error goes with the object, as today (G5).
- `g6_ports_that_changed_while_the_process_was_down_begin_again`: a new OUT port, and one that went; no row
  of the earlier life is left, and the reader restarts completely (G6; task 5b).
- `s8_the_size_of_the_plan_counts_after_a_new_beginning`: the stored size was 4 and the plan says 8 (S8).
- `g6_two_readers_with_other_inputs_leave_no_old_row`: both are erased in the one first write (G6, B6).
- `b4_a_reader_skips_what_its_starting_data_has_after_a_crash`: row 3 is used (B4).
- `c10_a_stored_notice_comes_once_after_a_crash`: also one that became due meanwhile (C10).
- `a16_c9_a_push_that_was_not_stored_gets_its_old_id`: A16.
- `a16_a_load_that_was_cut_begins_again`: `aLoadThatWasCutIsNotComplete`.
- `l3_no_accepted_push_is_taken_back`: `noAcceptedChangeIsTakenBack`, `aChangeIsAcceptedOnlyWhenDiskHasIt`.
- `c9_no_id_comes_twice_over_three_processes`: with a load, and a component that left and came back (C9).
- `c8_the_graph_time_is_never_before_the_stored_one`: each of the three clocks (C8).
- `l1_l3_l4_a_recorded_run_with_a_crash_replays`: stored, accepted and the beginning all occur (L1, L3, L4).


## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s7-13-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s7-13/`. While you work use `cargo check --locked -p drasi-graph-runner -p drasi-scripted-components -p drasi-graph-flow --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Add no `allow`; delete what loses its last user.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-graph-runner -p drasi-scripted-components -p drasi-graph-flow -p drasi-state-store-rocksdb --no-fail-fast`,
  `cargo clippy --locked -p drasi-graph-runner -p drasi-scripted-components -p drasi-graph-flow --all-targets -- -D warnings`, `cargo fmt -p drasi-graph-runner -p drasi-scripted-components -p drasi-graph-flow -- --check`,
  `cargo test --locked --doc -p drasi-graph-runner`, `cargo check --locked --workspace --tests`,
  `RUSTDOCFLAGS='-D warnings' cargo doc --locked --no-deps -p drasi-graph-runner`,
  `python3 lib/spec/overhaul/rule_tests.py`. The new tests 20 times in a row:
  `cargo nextest run --locked -p drasi-graph-runner -E 'test(/begins_from_store/)' --stress-count 20`
  (put the new tests in `graph-runner/tests/runner/begins_from_store.rs`).
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

The call site of the new beginning, as DrasiLib will write it, first. What you built for each task, in one line each. What changed in `graph-flow/src/` for task 5b, with its size. What step 16 must do with the new call (the names of an open erase, the plans, the inputs). Each existing test whose assertion changed, with why. What you saw of the Graph Time with a clock that was set back. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 240 minutes.
