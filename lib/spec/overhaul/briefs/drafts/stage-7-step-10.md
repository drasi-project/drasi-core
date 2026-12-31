# Stage 7, step 10: in a logged graph, one step of a component is one write
## What this step is
The example: `orders` -> `big-orders` -> `email`, with the store `disk`. `big-orders` has a state, an index
and a port for notices.

**Today** a step of `big-orders` is stored in three places, one after the other: the session of the index
commits, then the state is written, then the flow takes the step. The notices change after that. A crash
between two of them leaves a half. Step 9 puts a log under the flow, and keeps this order.

**The design.** C6: a step is one transaction. L1: it goes to `disk` whole: "its state, its positions and what
it sent", and steps reach `disk` in the order they happened. L4: after a crash the graph is never a half. In
`lib/spec/lcg.qnt` the actions `process` and `create` go through `logged`: one new world on `line`, or, with
`AHEAD == 0`, in `w` and `disk` in one action. `store` moves the oldest world of `line` to `disk`. `crash`
goes on from `disk`, and `line` is gone. The property is `theLineOfWritesHoldsEveryStepInOrder`. The models
have no index, no bytes of a state and no delayed work (C10): C6 and L1 put these in the write.
**This step.** The flow takes the step first, under the lock, and gives its write a place on the line. The
session of the index, the state and the notices go into the store with that same write. The next step (11)
makes the push of a source and a reaction wait for the store (L3, A15).
## What is there
The runner, in `graph-runner/src/`:
- `work.rs`: `Work::call_step` begins the session and calls the component. `Work::end_step` calls
  `World::commit_begins`, then `Session::commit`, then `take`, all in one piece that nothing cuts (`uncut`).
- `world.rs`: `World::finish` makes the outputs, calls `World::writes` (the state), then `flow.process`, then
  `takes_notices`, `may_have_caught_up` and `sent`. `World::push` writes the state, then calls `flow.create`.
- `world/commit.rs`: while a node `commits`, `puts_off` keeps a stop, a command and a failure for later,
  because the index is committed and the flow does not have the step yet.
- `world/notices.rs`: the list is `Node::notices`, in memory only. `sends_notice` is a step of its own:
  `create` by the hidden sender of the notices, and then the entry leaves the list of the component.
- `session.rs`: `Sessions` gives one session at a time (`Session::turn`). `state.rs`: `StateStore::write`
  cannot fail and cannot wait. `snapshot` is called under the lock (B4). The plan of the host brings the store
  (`ComponentPlan::state`), and also the index (`ComponentPlan::index`).
The store (`GraphLogStore`, `GraphLog`: `core-types/src/interface/graph_log.rs`):
- `write(GraphWrite { number, session, changes })` applies the open session of the component `session`, then
  the changes in their order, or nothing. It ends the session. Every later read sees it.
- Only `write` commits a session. `commit` is an error for the outermost `begin`, so `Session::commit` of
  today cannot be used with a log. A nested `begin` joins the open session. `rollback` does nothing after the
  write, until another session is open.
- An index changes only in a session. A step reads its own index changes. `get` and `scan` see applied writes
  only, never the bytes of a write that is still on the line.
- `write` refuses with `OutOfOrder`, `NoSession` or `SessionIsOpen`, and the log goes on. After `NotApplied`
  or `Unknown` it takes nothing more (`Closed`). `stored(number)` waits until the store has the write.
  `indexes(component)` is async, and gives the same indexes and session at each call.
RocksDB (`components/state-stores/rocksdb/src/graph_log.rs`, `graph_log/session.rs`, `index_session.rs`):
- `begin` waits while a write is in work (`turn`) and opens one transaction. The write adds its changes and
  its number to it and commits once. Two components do not wait for each other.
- When a change of an index fails, `State::has_half` stays set, also when the component ignored the error. The
  write that names the session then answers `NotApplied` and ends the log for the whole graph. After a failure
  or a `close`, `begin` and each call of an index are refused too.
- The outbox, the checkpoints and the live results have no place in `IndexSet`, and the runner does not name
  them (`IndexHandle`). Do nothing for them.
The stored form (`graph-runner/src/stored_form.rs`, not called by the frozen runner):
- `StoredForm::write` gives a `GraphWrite` with `session: None`. Its text asks the caller to add the session
  and the state changes AFTER the changes that are there, because a component that left is erased first.
- `CallersPart` is bytes: the last part of each component is one row (`keys::PART`), with its epoch and step.
  It comes from `GraphFlow::with_part`, and it belongs to the component whose action it was.
The flow (`graph-flow/src/`): `next_write` gives one write at a time, and none while one is out. `process` and
`create` put one write on the line. A refusal (`Reason::LineIsFull`) has changed nothing. At `ahead` zero
`is_in_an_action` holds until `store(number)`.
The scripted store (`components/scripted/src/state_store.rs`, a dev-dependency already): `fail_write(n)`,
`crash_at_write(n)` (the store does not have it), `crash_after_write(n)` (it has it, and nobody heard),
`hold_write()`, `hold_stored()`, `writes()`, `crashed()`, `restart()`. No word of it makes a change of an
index fail.
From step 9, not in the frozen tree: `Options { log: Some(LogOptions { log, steps_behind }) }`, the task of
the line, and calls that wait and are asked again. You need: `<STEP-9: the entry of the line, with the names
of its moment>`, `<STEP-9: how a call of the work waits for room>`, `<STEP-9: the one error of a failed
store>`, `<STEP-9: how World holds the two flows>`.
## Tasks
A memory graph keeps its order, its speed and its tests. All of this is for a runner with a log.
1. **The flow decides first.** When a step has ended well, the runner asks the flow under the lock. Only when
   the flow took the step does the state change, does the list of notices change, and does the session go to
   the line. When the flow says "wait", nothing has changed and the session stays open. When the component
   gives back the record in that wait (A11), the session is rolled back and no write has anything of the step.
2. **One write has all of it.** The entry of the line has what the flow gave, the id of the component whose
   session it is (none without an index), its state changes and its notices. All are put there under the lock
   of that action. The order is: the session, the rows of the flow, the state and the notices.
3. **A push is one write too.** The state that a source wrote and the position in its own log (`log_position`,
   `PortLog`) go with the `create`. So does the state that a transform of an IN port remembers, also when it
   leaves nothing of the record: `call_step` gives no session then.
4. **A notice that is sent is one write.** The record of the hidden sender and the end of the entry in the
   list of the component are in the same write. Else a crash sends the notice twice, or never. The hidden
   sender has the id of the component and no state. Where the list has its rows (the caller's part, or the
   bytes of the component) is yours: say why. Rows of an earlier epoch must never come back as valid.
5. **The session belongs to the line after the flow took the step.** No stop, abort, drop or panic of the
   component rolls it back. The next `begin` of the same component waits until the write is applied, or its
   changes would join the session before. It need not wait for "stored". Steps of other components go on.
6. **The reads.** What a component reads in a step has what that step wrote, and every step of it before that,
   stored or not. The snapshot for a reader that starts is the state at the moment at which it takes its place
   in the buffer (B4), so it has the steps on the line too. It is still made under the lock, and never waits.
7. **What is put off.** In a logged graph the step is in the flow before its session commits. So no stop,
   command or failure can take it back, and none has to be put off for that. The object still goes back only
   when no session of the component is open and the store has answered (`Sessions::are_over`). `flow_of` stays
   true: `waits_for_store` and `put_off` say what is so.
8. **A step that fails** is rolled back, uses no number of the line and fails only its component (S5).
9. **A store that fails** is `<STEP-9: the one error of a failed store>`. A `begin` or a call of an index that
   is refused because the log is closed is this error too, and no failure of the component.
10. **The watcher** keeps its four duties. What is told is made before the flow takes the records and told
    after it did. `finish` returns `false` for a record that was given back. `sent` calls `tells_who_lost`.
    `settle` calls `tells_loads_that_ended`. A step that waits for the line and asks again tells each moment
    once.
11. **The texts.** The sections "Notices" and "The index store" of `lib.rs`, the docs of `StateStore`,
    `IndexStore::session` and `StoredForm::write`, and the root `AGENTS.md` say what is true after this step.
## Decided for you
- "The flow decides the step first, then the index, the state, the notices and the write of the flow commit
  together, in the order of the flow." (`plan.md`, stage 7, step 10)
- At `stepsBehind` zero the action has two halves, and between them the flow core refuses every action (choice
  53). "Stored" is the word of the store: "stored through write n" (choice 54).
- `present_state` answers from the state only: "The graph gives no snapshot of an index store"
  (`call-sites.md`, section 1.5). So B4 needs one moment of the bytes, and none of the index.
- `GraphLog` has no snapshot, and you add none (choice 55). If task 6 needs one, stop and ask.
## Not in this step
Step 11: the push that waits for its own write, a reaction as an edge (L3, A15), the rest of L6. Step 12: the
load, the erasure and the complete restart on the line (open point 1). Step 13: a runner that begins from a
store with data; the events for a write, "accepted" and a crash. Steps 15 and 16: anything in `lib/`. No
change in `graph-flow/`, in a store, or in a model.
## Tests
A new file `tests/runner/one_write.rs`, a module of `tests/runner/main.rs`, over the scripted store. The
components start with `Start::Empty`. After a crash or a failure the test opens the log again and reads its
rows and indexes (`scan`, `indexes`): no runner begins from them yet. All follow
`theLineOfWritesHoldsEveryStepInOrder`, or the rule that is named.
- `l1_c6_a_step_is_one_write_with_its_state_its_index_its_notices_and_its_records`: `writes()` goes up by one,
  and the store has all four parts. Before it, with `hold_write()`, it has none.
- `l1_the_state_goes_after_the_rows_of_the_flow`: a component that is removed and added again under its id
  keeps what its new object wrote. (`LogChange::Erase` goes first.)
- `l1_the_sessions_of_two_components_are_applied_in_the_order_of_the_flow`: both sessions are open at once.
- `l1_c6_a_push_is_one_write_with_the_state_of_its_source`: action `create`.
- `c6_a_step_reads_what_it_wrote`: the state and the index, before any write.
- `l2_c6_the_next_step_reads_a_step_that_the_store_does_not_have`: `hold_stored()`, `steps_behind` 2.
- `l1_the_next_session_of_a_component_waits_for_the_write_of_the_one_before`: `hold_write()`; each write has
  only the index changes of its own step.
- `b4_l2_a_reader_that_starts_gets_the_state_of_the_moment_of_its_place`: the sender has a step on the line.
- `c6_s5_a_step_that_fails_leaves_nothing_in_a_write`: no state, index, notice, record or number.
- `a11_l2_a_step_that_gives_back_its_record_while_it_waits_for_the_line_leaves_nothing`.
- `l1_g4_an_abort_after_the_flow_took_the_step_does_not_cut_its_write`: the object comes back after the write.
- `c10_l1_a_notice_that_is_sent_leaves_the_list_in_the_same_write`.
- `l1_a_write_that_fails_leaves_the_one_error_and_no_half`: `fail_write(n)`; no component is Failed.
- `l4_a_crash_at_a_write_at_zero_leaves_nothing_of_the_step`: `crash_at_write(n)`; action `crash`.
- `l4_a_crash_after_a_write_at_zero_leaves_all_of_the_step`: `crash_after_write(n)`, between the halves.
- `l2_c6_a_step_that_waits_for_the_line_is_told_once`: with a watcher.
Every test that exists passes unchanged, above all `c6_…` in `index.rs` and `store.rs`, and `watch.rs`.
## Open points for main
1. **A session without an action of the flow. This blocks every component with an index.** `Work::clear` and
   `starting_step` (`finish_starting_data`) commit a session and the flow gives no write for it. A first start
   is hit too: `World::built` with `false` calls `numbers_anew`, which asks for a `clear`. With a log that
   commit is an error. The load and the erasure are step 12. Choices: (a) writes of the runner's own on the
   line, which the flow does not number (`StoredForm::write` takes its own number); (b) an emptying joins the
   first session after it, and loads stay refused until 12; (c) 10 and 12 are one step. The survey (2.8)
   proposes that a load writes as it goes. Whether such a write counts for `stepsBehind` is not decided
   (survey 5.17).
2. **Where the state of a logged component is.** `ComponentPlan::state` and `index` come from the host.
   `indexes()` is async and `Runner::add` is not. Choices: the host asks the log and fills the plan; or the
   runner does, and the plan has none. And: the whole state in memory with its changes in the writes (reads
   and snapshots are free, the memory grows with the state), or only the steps on the line in memory over
   `get` and `scan` (then a snapshot of one moment needs more than the interface has). The plan, "Open after
   step 2", point 1, says that a read-only view "is decided before step 10". I found no decision.
3. **A change of an index that fails and that the component ignores** ends the log of the whole graph in
   RocksDB. Today it harms one component at most. Choices: accept it as a failure of the store; or the runner
   sees each failed call of an index and fails the step. No rule names this case. The scripted store does not
   do this, so a test needs RocksDB or a new word in the kit.
4. **The time of the commit for the watcher.** `Moment::StepEnded` has `commit`, the time of the index store.
   Now the step ends in the flow before its write. Choices: none in a logged graph; or tell the step after the
   write.
5. **Several applied writes that are not stored.** The survey (3.3) lets one sync cover several writes. The
   flow gives no second write before `store(number)` of the first, so each write waits for its own sync, also
   with `stepsBehind` above zero. The rules allow it; it costs speed.
6. **Notices in the write.** The plan lists "delayed work and notices in the write" under what the models do
   not decide, "Later", for the owner. The plan line of this step puts them in the write (survey 5.13: from L1
   and C6).
7. **The survey is older than the code.** Now the kit has a store, and `GraphLog::write` commits the session,
   not the runner. Its file list for this step lacks `line.rs` (step 9), `stored_form.rs` and its folder,
   `plan.rs`, `work/load.rs` and `lib.rs`.
