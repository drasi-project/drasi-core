# Runner: the load, the erasure and the complete restart on the line
## What this step is
Running example: the source `orders` sends to `big-orders`, which sends to the reaction `email`. `disk` is the
store of the graph. `big-orders` loads its starting data from `orders`, and `email` loads from `big-orders`.

**Today.** A logged runner refuses `big-orders` with `RunnerError::LoadsIntoALog`, because a load does not put
what it changes on the line of writes. It also refuses two calls for a component that has data.

**The design.** All of it is in `lib/spec/lcg.qnt`, if no other file is named.
- B2, B3: `openStreams` begins a load and `finishLoad` ends it. `openStreams` is `inMemory`: it is no write.
  `finishLoad` is `logged`. Between the two the model has nothing: "In the models a load is two steps" (rules
  page, section 12). `disk` learns the phase Loading from the next write of any component.
- A15: "A reaction takes its position in a sender's buffer, and the state of a sender, only when `disk` has
  every step of that sender." This is `mayTakeItsPlace`. A load from inputs asks it in `openStreams`, and a
  load from a provider in `finishLoad`, because only there does it take its position (A9).
- A8, S3: a load is given up. This is part of another action (`settled`), or of the stop or the failure of the
  component (`halted`). The component then has no position and no step (`unplaced`), with the same epoch.
- A16: "A component that had not finished its load begins it again" after a crash (`awake`).
- B6, B7, A14: `restart` is `logged`. It leaves nothing (`restarted`), the epoch goes up by one, and each
  reader with a place loses it. That reader restarts by a write of its own.
- LG3: only a removal erases (`follow` in `graph_flow_logged.qnt`: `released`, then `begunAgain`).

**This step makes** loads, their end, what a cut load leaves, the complete restart around a load, and the two
refused calls right in a logged runner. **The next step** (13) lets a runner begin from a store that has data.

## What is there
**Flow core, `graph-flow/src/`**
- `flow.rs`: `begin`, `open_streams` (from inputs) and `finish_load` (from a provider) call
  `require_senders_stored` and answer `Reason::SenderNotStored`. `Flow::restart` is there.
- `action.rs`: `Action::is_logged` is false for `OpenStreams` and `Failure`, true for `FinishLoad`, `Restart`.
- **No call puts a write on the line for one step of a load.** `Flow::leave` writes only for a logged action,
  and `with_part` carries a part of the caller only with such an action. See open point 1.
- `graph_flow.rs`: `change_inputs` refuses a reader that has data (`GraphError::ReaderKeepsItsData`), and
  `ReportFault::AddedAgainTooEarly` refuses a component that comes back before the flow released it.

**Runner, `graph-runner/src/`: what step 10 made**
- The erasure (`LogChange::Erase`) goes in the write of the action, through `World::is_erased` in
  `world/on_the_line.rs`: for a new object without the data and for a removal (`World::reports`), and for a
  complete restart (`World::begins`). `With` is what goes with one write, for ONE component.

**Runner: what is missing**
- `world/load.rs`, `begins_to_load`: only `SenderHasNoState` is "not yet". `SenderNotStored` is returned as an
  error, also by `finish_load`, which puts no row with its write. `empties` and `numbers_anew` empty the
  memory only: "What a load that was given up had written goes".
- `finish_starting_data` puts state and notices in memory only. `work/load.rs`, `starting_step`, does not use
  the session of the step, so the changes of an index would be rolled back.
- `data_stands_at` (B4) changes two things in memory: `has_up_to` of the reader, which says what the starting
  data has already, and the `PortLog` of the SENDER. `lost_at_the_load` and `owes_its_error` are in memory
  too. `stored_form/component.rs` has a row for the state, the notices and the `PortLog` only.
- `world/sender_back.rs`: `sender_is_back` reports the reader without an object, moves the connection, and
  reports the object again. In a logged graph the reader keeps its data (LG2), so the flow refuses the move.
- `world/replan.rs`: `prepares_for` answers `GraphError::IsNotErased` when a component had an object that has
  gone. It answers `RunnerError::HasRun` for every component that has run, in both kinds of graph.
- `Rest` in `on_the_line.rs` holds the second write of a call. It has no part for a change of a connection.
- `LogChange::Erase` in `core-types/src/interface/graph_log.rs`: "Only the session of the write itself may be
  open for this component. What that session wrote is removed too." So one write cannot erase the rows of a
  cut load and also keep the index of the first step of the next load.

**G10 lands beside this step.** Both change: `World::settles`, `World::begins`, `World::begins_to_load`,
`World::finish_load`, the end of `Work::load_all`, and `gets_starting_data` in `world/idle.rs`. Under G10
somebody asks for the end of a load a second time. Task 4 needs the same. Build one way, not two.

## Tasks
1. **The refusal goes.** A logged runner takes each `Start`. `LoadsIntoALog` and its texts are gone, and
   `ComponentPlan::loads` too when nothing uses it. `HasItsOwnStore` stays (L5).
2. **A step of a load is one write** (L1, B2). It has the session of the index, the state, the notices and
   what a transform remembers. No write has a part of a step. A step whose load was given up before the flow
   took it puts nothing on the line and leaves nothing in memory. A step waits for room as every step does,
   and the next step of the component waits until the log has applied this one. Needs open point 1.
3. **The end of a load is one write** (`finishLoad`). After a crash behind it, `big-orders` is Ready and does
   not load again. After a crash before it, it loads again (A16). What the reader must know later is on `disk`
   by then: a change that the starting data has already is not given a second time (B4). See open point 4.
4. **A15 for a load.** `SenderNotStored` is a wait: no error, no failure, and the reader is asked again when
   the store has more. `email` from its inputs waits before `open_streams`: its position and the state of
   `big-orders` are of one moment, and `disk` has every step up to it. `email` from a provider loads at once
   and waits only at the end, with its data kept and the provider not asked again. While it waits, the senders
   are held by `<STEP-11: how the senders of a waiting reaction are held>`. `big-orders`, a continuous model,
   never waits for this. The runner knows a reaction by `<STEP-11: the role in the plan>`.
5. **A load that was given up leaves nothing that counts** (A8, S3, S5, A16). This holds for a stop, a failure
   of the reader or its sender, a sender that begins again, and a lost place. The next load begins with no old
   row, no old notice and an empty index, in memory and on `disk`. See open point 3.
6. **A complete restart around a load** (B6, B7). `big-orders` lost its place and a person starts it: the
   restart is one write that erases, and then it loads. `email` restarts by a write of its own. A crash
   between two of them leaves each component as before its restart, or empty.
7. **`sender_is_back` in a logged graph** (LG3, B6). The reader is erased through the line, its connection
   moves, and it begins again with a new epoch and the same object. The call is whole at `stepsBehind` 0 too:
   nothing comes between its writes. A refusal changes nothing, as `tries` promises today. The reader's error
   stays until a start request (G9). See open point 5.
8. **`replan` in a logged graph.** A component that has never run and whose object has gone gets its new plan.
   What the graph kept of it is erased first, through the line. The call is whole, as in task 7. A component
   that has run is refused with `HasRun`, as in a memory graph. See open point 6.
9. **What a host sees stays right.** Each `Event` and each `Observed` moment comes once, also when a step or
   an end waits and is asked again. `Runner::idle` does not return during a load that can go on. `close` and a
   store that fails end a load as they end a step, and each object comes back.
10. **The texts.** `graph-runner/src/lib.rs` (the row of `Runner::add`, the rows of `replan` and
    `sender_is_back`, the end of "A logged graph", "A sender that was removed and is added again"), and the
    line of `graph-runner/` in `drasi-core/AGENTS.md`, which says that a component that loads is refused.

A memory graph keeps its behaviour, its speed and its tests: a step gets no new wait, copy or allocation.

## Decided for you
From `choices.md`, with the step of stage 7:
- "In a logged graph the emptying of a component is a change in the write of the action that makes it begin
  again, never a session of its own [...] The steps of a load have the same fault and are step 12" (step 10).
- "The state of a logged component is whole in memory, and each change of it is in the write of its step": a
  reader gets the state "made under the lock at the moment at which it takes its place" (step 10; B4, C6).
- "While a reaction waits for the store to take its place, its senders put no new write on the line" (11).
- "One component has at most one step that the log has not applied" (step 10; L1). "A call that was taken and
  needs several writes is finished before anything else" (step 9; B1).
- "A connection of a logged graph changes only for a reader that keeps nothing [...] erase the reader through
  the line, change the connection, bring it back (LG3)" (step 3).
- "The notices of a component are one row each in its part of the log" (step 10). "The epochs of the outputs
  are even numbers and those of the loads odd ones" (step 5). A load has its number before its first write.

## Not in this step
- A runner that begins from a store with data, and a crash inside one runner: step 13.
- Rule G10. DrasiLib, its status and its removal: steps 15 and 16. Several writes in one answer of the store.
- A change of a model, a property or a rule. If one seems to be needed, stop and tell main.

## Tests
In `graph-runner/tests/runner/`, with `Logged` of `logged.rs` and the script of `disk`. Tests of a wait or of
two writes run at `stepsBehind` 0, 1 and 3. `b2_b3_a_runner_with_a_log_refuses_a_component_that_loads` goes:
one line in `lib/spec/overhaul/deleted-tests.tsv`.
- T1 `l1_b2_a_step_of_a_load_is_one_write`: index, state and notice together (L1). And
  `l1_a_step_of_a_load_that_was_given_up_leaves_nothing`: a stop during the step (A8).
- T2 `b2_a14_the_end_of_a_load_is_one_write`: Ready, positions (`theLineOfWritesHoldsEveryStepInOrder`).
- T3 `b4_l4_disk_knows_what_the_starting_data_has`: a crash after the end; the log has the position (B4).
- T4 `a15_a_reaction_that_loads_from_its_inputs_waits_for_the_store`: hold the store; no position, no request
  for the state; then both, of one moment (`aReactionIsGivenOnlyWhatDiskHas`).
- T5 `a15_a9_a_reaction_with_a_provider_waits_only_at_the_end`: the provider is asked once. And
  `a15_a_continuous_model_that_loads_does_not_wait_for_the_store`.
- T6 `a15_s3_a_reaction_that_loads_begins_while_its_sender_is_busy`: `orders` pushes without a pause.
- T7 `b5_s3_a_sender_never_waits_for_a_reader_that_loads`: the reader is Failed, and `disk` keeps nothing of
  its load that counts (`aReaderThatLoadsKeepsItsPosition`).
- T8 `a16_a_large_load_that_was_cut_leaves_no_row_twice`: a load of 250 changes, cut, then loaded again
  (`aLoadThatWasCutIsNotComplete`). Once with a crash at each write of the load.
- T9 `b6_a14_a_complete_restart_goes_through_the_line`: one write erases, and the load follows it
  (`aComponentThatStartsAgainHasNothingLeft`).
- T10 `b7_l4_a_crash_between_the_restarts_of_two_components_leaves_each_whole` (B7, L4).
- T11 `lg3_b6_a_reader_begins_again_when_its_sender_is_added_again`: as the test of `sender_back.rs`, logged;
  a push beside the call does not come between its writes (`aComponentThatLeftTheGraphHoldsNoPlace`). And
  `lg3_a_refused_return_of_a_sender_changes_nothing`: no write, and `Logged::seen` is the same.
- T12 `g9_a_reader_in_error_stays_in_error_when_its_sender_is_added_again` (G9, LG6).
- T13 `lg3_a_component_whose_object_has_gone_gets_a_new_plan` (`replan`), and `HasRun` after a run.
- T14 `l1_a_store_that_fails_during_a_load_ends_the_graph`: at a step and at the end; no component is Failed.
  And `b2_a_change_of_the_index_that_fails_in_a_load_fails_the_step`: `fail_index_change`.

## Open points for main
1. **A write for one step of a load.** No action of the model and no call of the flow core has it. (a) A new
   call in `graph-flow` puts a write that changes nothing of the flow, for a component that loads. The survey
   (2.8) proposes to write as the load goes. (b) Everything of the load goes with `finishLoad`: the model as
   it is, but one session stays open and the memory grows. Is (a) a change of the model, and who writes it?
2. **Does such a write count for `stepsBehind`?** The plan has it under "Later". Survey 5.17: "Each count is
   safe for the rules. It changes only the speed."
3. **Which write erases what a cut load left?** `openStreams` has none, and giving up a load can be part of a
   write of another component. (a) A write of its own before the first step of the next load; (b) the write in
   which the load is given up, if there is one; (c) a marker. "Never a session of its own" speaks of an
   action that makes a component begin again, and a cut load is no such action in the model.
4. **What the reader and the sender learn from a load** (`has_up_to`, `PortLog`). No row holds the first, and
   the second is a row of ANOTHER component than the one that writes. Which write has them (L1, L4)?
5. **The error after `sender_is_back`.** LG6: a removal ends the error. The runner keeps it in memory for G9.
   The way through an erasure takes it off `disk`, so a crash forgets it. Is that right, or is it a row?
6. **`replan` "after a run".** Plan, step 9, says that it answers "not erased" after a run. The code answers
   `HasRun` there, in both graphs. "Not erased" comes only when an object has gone and never ran. Task 8
   follows the code. Is that what is meant?
7. **A large erasure.** The survey (2.8) wants a marker in the write of the restart and the erasure after it.
   Choices.md puts the erasure in that write, and step 10 built that. So does the brief.
8. **Two places where the survey is behind the code.** It says that `clear` empties an index after a restart:
   since step 10 only in a memory graph. It says that the write of `begin` says Loading: `openStreams` has no
   write, and the next write of any component says it (`Marks::advance` in `graph-flow/src/log.rs`).
