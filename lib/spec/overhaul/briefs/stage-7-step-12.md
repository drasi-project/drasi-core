# Stage 7, step 12: the load, the erasure and the complete restart on the line

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vk/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb`.
Two engineers build on this machine of 18 processors at the same time. Set in every shell, before cargo:
`export CARGO_BUILD_JOBS=9 NEXTEST_TEST_THREADS=9` (half of the machine for your builds and your tests).
Your name for messages and labels is `s7-12`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- Engineers of stage 6 work in `lib/`. You change nothing in `lib/`.
- One engineer writes new test files under `components/test-graph/tests/random_runs/`. Not yours.
- Nobody else writes in `graph-runner/` or `components/scripted/` now. You change no file of `graph-flow/`:
  if a task seems to need one, stop that task and tell `main`.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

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
  and `with_part` carries a part of the caller only with such an action. So a load is one transaction (task 2).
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

**The list above was read before stage 7, step 11 and rule G10 were built.** Both are in your copy now, and
both changed `World::settles`, `World::begins`, `World::finish_load`, the end of `Work::load_all` and
`gets_starting_data` in `world/idle.rs`. The block below says what they made. Where the list above and the
code differ, the code counts: for one, the end of a load no longer returns `SenderNotStored` as an error.

**What stage 7, step 11 and rule G10 made in the files that you change** (both are in your copy)
- Step 11, `graph-runner/src/world/edges.rs` (new): a push waits for the store, and a reaction gets a record
  and its place only when the store has it (`NotYet`, `may_send`, `is_held`, `begins_first`). The accepted
  counts and the entries of the pushes are not stored: that is step 13.
- Rule G10, part 2: a reader that does not load from its inputs waits, without an error, until each of its
  senders has an object. `World::takes_its_place` (`world/edges.rs`) is the one way to take a place: it calls
  the flow's `begin`, or `finish_load` when `has_read_its_data`, and a refusal with
  `Reason::SenderHasNoObject` or `Reason::SenderNotStored` becomes the mark `Node::not_yet`. `World::finish_load`
  (`world/load.rs`) marks the load as read, tells `LoadOutcome::Done` and settles; the place comes from
  `takes_its_place`, also in a later `settle`, and the provider is not asked again. Use this way: the end of a
  load is asked a second time through it, and you build no other.
- Its engineer wrote: "A loaded reader that waits in a logged graph is not tested: such a plan is refused
  until stage 7, step 12." That test is yours now: a reaction with a provider in a logged graph waits at the
  end of its load, first for the object of a sender (G10) and then for the store (A15).
- Open after step 11, and yours: the extra turn that a push gives after it waited for the store
  (`World::gives_a_turn` in `world.rs`, called in `work.rs`) changes nothing that a test can see, because the
  answer of the store wakes the reader first. Take it out, with its text in `lib.rs`, and say in the report
  that `l6_a_reader_that_only_needs_its_turn_is_not_lost_after_the_wait` still passes 20 times in a row.
- Your copy has the changed models of rule G10 under `lib/spec/` (done and checked by others). The main tree
  does not have them yet. You change none of them.

## Tasks

1. **The refusal goes.** A logged runner takes each `Start`. `LoadsIntoALog` and its texts are gone, and
   `ComponentPlan::loads` too when nothing uses it. `HasItsOwnStore` stays (L5).
2. **A load is one transaction** (B2, B3: in the models a load is two steps, and only its end is a write).
   The steps of a load put nothing on the line. They all work in ONE session of the index, which stays open
   for the load, and the state, the notices and what a transform remembers stay in memory. A step of a load
   needs no room on the line and waits for no write.
3. **The end of a load is one write** (`finishLoad`). After a crash behind it, `big-orders` is Ready and does
   not load again. After a crash before it, it loads again (A16). What the reader must know later is on `disk`
   by then: a change that the starting data has already is not given a second time (B4). The write of
   `finishLoad` has all of the load: the session of the index, the state, the notices, what a transform
   remembers, and the rows named under "Decided for you".
4. **A15 for a load.** `SenderNotStored` is a wait: no error, no failure, and the reader is asked again when
   the store has more. `email` from its inputs waits before `open_streams`: its position and the state of
   `big-orders` are of one moment, and `disk` has every step up to it. `email` from a provider loads at once
   and waits only at the end, with its data kept and the provider not asked again. While it waits, the senders
   are held by the mark `Node::not_yet = Some(NotYet::SendersNotStored)` of the reaction
   (`graph-runner/src/world/edges.rs`): while a reader has it, `World::may_send(sender)` is false for a new push,
   step or notice of its senders, and each answer of the store asks again (`begins_first`).
   `World::takes_its_place` sets the mark, for a component that starts empty and for one that has read all
   of its starting data. `begins_to_load` does not handle `Reason::SenderNotStored` from `open_streams` yet:
   give it the same mark. `big-orders`, a continuous model,
   never waits for this. The runner knows a reaction by `ComponentPlan.role` (`Role::Reaction`), which `built` and `replan` check against the object (`RunnerError::OtherRole`).
5. **A load that was given up leaves nothing that counts** (A8, S3, S5, A16). This holds for a stop, a failure
   of the reader or its sender, a sender that begins again, and a lost place. The session of the load is
   dropped, and the memory is emptied as today. Nothing of the load was on the line, so `disk` has nothing to
   erase. The next load begins with no old row, no old notice and an empty index.
6. **A complete restart around a load** (B6, B7). `big-orders` lost its place and a person starts it: the
   restart is one write that erases, and then it loads. `email` restarts by a write of its own. A crash
   between two of them leaves each component as before its restart, or empty.
7. **`sender_is_back` in a logged graph** (LG3, B6). The reader is erased through the line, its connection
   moves, and it begins again with a new epoch and the same object. The call is whole at `stepsBehind` 0 too:
   nothing comes between its writes. A refusal changes nothing, as `tries` promises today. The reader's error
   stays until a start request (G9).
8. **`replan` in a logged graph.** A component that has never run and whose object has gone gets its new plan.
   What the graph kept of it is erased first, through the line. The call is whole, as in task 7. A component
   that has run is refused with `HasRun`, as in a memory graph.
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
- **A load is one transaction, as the models have it.** No call of the flow core puts a write on the line
  for a piece of a load, and you add none: `graph-flow/` has one function for each action of the models. The
  price is known: the changes of a whole load are in one open session, and its end is one large write. A
  write for each piece of a load needs a new action in the models first, and that is the owner's to decide.
  Say in the report what a load of 100,000 changes costs in memory and in the time of its last write, if you
  can measure it with the scripted store.
- **What a reader must know after its load is in ITS rows, in the write of `finishLoad`** (L4: what the store
  has is of one moment): `has_up_to` gets a row of its own kind in `stored_form/component.rs`. The `PortLog`
  of the sender, as it stands at that moment, goes in the same write: `With` then carries one row of another
  component. Make that the only such case, and name it in the code.
- **An error that the runner keeps for a reader is a row of that reader** (G9, LG6: only a start request ends
  an error, and a crash does not). `sender_is_back` erases a reader that is in error and brings it back: the
  write that brings it back puts the row again, and the write of the start request that ends the error takes
  it away. An error that a cut load found (`lost_at_the_load`) needs no row: after a crash the component
  loads again (A16) and finds it again, or not. Nothing reads the row before step 13.
- **`replan` follows the code**: `HasRun` for a component that has run, in both kinds of graph. "Not erased"
  is only for a component whose object has gone and that never ran.
- **A large erasure is in the write of its action**, as step 10 built it. No marker.
- The survey (`.overhaul/surveys/stage-7.md`) is behind the code in two places: `clear` empties an index
  after a restart only in a memory graph, and `openStreams` has no write (the next write of any component
  says Loading). The code and this brief count.
- **Rule G10 changes the same functions** (`World::settles`, `begins`, `begins_to_load`, `finish_load`, the
  end of `Work::load_all`, `gets_starting_data`). If it is in your copy, use its way to ask for the end of
  a load a second time. If it is not, build that way so that a second cause can be added.

## Not in this step

- A runner that begins from a store with data, and a crash inside one runner: step 13.
- Rule G10. DrasiLib, its status and its removal: steps 15 and 16. Several writes in one answer of the store.
- A change of a model, a property or a rule. If one seems to be needed, stop and tell main.


## Tests

In `graph-runner/tests/runner/`, with `Logged` of `logged.rs` and the script of `disk`. Tests of a wait or of
two writes run at `stepsBehind` 0, 1 and 3. `b2_b3_a_runner_with_a_log_refuses_a_component_that_loads` goes:
one line in `lib/spec/overhaul/deleted-tests.tsv`.
- T1 `b2_a_load_puts_nothing_on_the_line_before_its_end`: the store sees no write of the load, at a held
  store too. And `a8_a_load_that_was_given_up_leaves_nothing`: a stop during the load; no write, empty index.
- T2 `b2_a14_the_end_of_a_load_is_one_write`: Ready, positions, and index, state and notices of the whole
  load together (`theLineOfWritesHoldsEveryStepInOrder`).
- T3 `b4_l4_disk_knows_what_the_starting_data_has`: a crash after the end; the log has the position (B4).
- T4 `a15_a_reaction_that_loads_from_its_inputs_waits_for_the_store`: hold the store; no position, no request
  for the state; then both, of one moment (`aReactionIsGivenOnlyWhatDiskHas`).
- T5 `a15_a9_a_reaction_with_a_provider_waits_only_at_the_end`: the provider is asked once. And
  `a15_a_continuous_model_that_loads_does_not_wait_for_the_store`.
- T6 `a15_s3_a_reaction_that_loads_begins_while_its_sender_is_busy`: `orders` pushes without a pause.
- T7 `b5_s3_a_sender_never_waits_for_a_reader_that_loads`: the reader is Failed, and `disk` keeps nothing of
  its load that counts (`aReaderThatLoadsKeepsItsPosition`).
- T8 `a16_a_large_load_that_was_cut_leaves_no_row_twice`: a load of 250 changes, cut, then loaded again
  (`aLoadThatWasCutIsNotComplete`). Once with the log opened again before the end: it has nothing of the load.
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


## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s7-12-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s7-12/`. While you work use `cargo check --locked -p drasi-graph-runner -p drasi-scripted-components --tests` and only the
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
  `cargo clippy --locked -p drasi-graph-runner -p drasi-scripted-components --all-targets -- -D warnings`, `cargo fmt -p drasi-graph-runner -p drasi-scripted-components -- --check`,
  `cargo test --locked --doc -p drasi-graph-runner`, `cargo check --locked --workspace --tests`,
  `python3 lib/spec/overhaul/rule_tests.py`. The new tests 20 times in a row:
  `cargo nextest run --locked -p drasi-graph-runner -E 'test(/loads_logged/)' --stress-count 20`
  (put the new tests in `graph-runner/tests/runner/loads_logged.rs`).
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

What you built for each task, in one line each. The rows of a component in the log after your step, by kind. How a load holds its one session and gives it to the line. Each existing test whose assertion changed, with why. What step 13 (begin from a store) must know, above all which rows it must read. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 220 minutes.
