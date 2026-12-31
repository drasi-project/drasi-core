# Stage 7, step 10: in a logged graph, one step of a component is one write

YOUR TREE IS A COPY: `<work>/.overhaul/trees/vb/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb`.
Your name for messages and labels is `s7-10`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `s6-6` (stage 6, the switch) works in `lib/`. You change nothing in `lib/`.
- Nobody else writes in `graph-runner/` or `components/scripted/` now. Another engineer may work in
  `graph-flow/` (when a reader takes its place). You change no file of `graph-flow/` and no store but the
  scripted one (one word, see "Decided for you").
- Step 9 (the runner with a log) is IN your copy. Read `graph-runner/src/lib.rs` and the file of the line
  first, then `tests/runner/logged.rs`: they are newer than every other text about the runner.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.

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
the line, and calls that wait and are asked again. You need: `line(shared, log) of src/line.rs, which takes World::next_write() -> Option<ToStore { write, names, epochs }>`, `Shared::world_if(can), then Shared::world_when(Some(at), can), with World::has_room() and World::is_free()`, `RunnerError::StoreFailed(cause)`, `enum Flow { Memory, Logged } of src/world/flow.rs`.

**What step 9 made, from its report (check each in your copy):**
- The line: one task, `line(shared, log)` in `src/line.rs`, woken by the unlock of the world when there is a
  write. It takes `World::next_write()` under the lock (`ToStore { write: Arc<FlowWrite>, names: Arc<Names>,
  epochs: StoredEpochs }`: the names and the epochs are those of the moment in which the flow put the write on
  the line), makes the rows (`stored_form`) and calls `GraphLog::write` without the lock. The store has a
  write when `GraphLog::stored_through()` has reached its number, not when `write` returns. One write is out
  at a time.
- The two flows: `enum Flow { Memory(..), Logged(..) }` in `src/world/flow.rs` (`LoggedFlow =
  GraphFlow<Stored, Logged<Stored, CallersPart>>`), with `Flow::as_logged()` and `as_logged_mut()`. What only
  a logged world keeps is `OnTheLine` (`src/world/on_the_line.rs`), with the `Rest` of a call that needs more
  than one write: it is finished before any other call, push or step.
- Who waits: the work of a component asks `Shared::world_if(can)` and, only when that gives nothing,
  `Shared::world_when(Some(at), can)` (`src/shared.rs`), which marks the component
  (`World::waits_for_the_store(at)`) and asks `can` again after each answer of the store. The two questions
  are `World::has_room()` and `World::is_free()`. The end of a step has a loop of its own (`Work::end_step`:
  `can_take`, then `commit_begins`). A call of the controller answers `RunnerError::WaitsForTheStore` and has
  changed nothing; `Runner::with_room(object, call)` asks it again.
- A failed store: every call gets `RunnerError::StoreFailed(cause)`, objects come back with
  `EndedBy::StoreFailed`, and no component gets `Event::Failed`.
- What it left for you: a write has `session: None`; the state, the indexes and the notices are not in the
  log; and THE COMMIT OF THE INDEX STILL COMES BEFORE THE WAIT FOR ROOM, so a store that fails there leaves a
  committed index without its step. Task 1 turns that around.
- Its tests are `tests/runner/logged.rs` (20 tests). They stay green: say in the report each one whose
  assertion you had to change, with why. Clippy's `result_large_err` fires on a closure for `built` or `runs`
  in `with_room`; two tests allow it there.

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
9. **A store that fails** is `RunnerError::StoreFailed(cause)`. A `begin` or a call of an index that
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
- The state and the indexes of a logged component come from the log of the graph, and the runner takes them
  (L5, M1: one choice for the whole graph, no store of its own for a component). With a log the plan of a
  component names no store and no index, and one that does is refused with an error of its own type. The
  runner asks `GraphLog::indexes(component)` in the work of the component, which can wait: `Runner::add` stays
  a call that does not wait.
- The state bytes of a logged component are whole in memory, as in a memory graph, and each change of them is
  in the write of its step. So a read costs nothing, and the snapshot for a reader that starts (B4) is made
  from memory under the lock. `GraphLog` gets no snapshot and no read-only view.
- The emptying of a component is never a session of its own in a logged graph. It is a change
  (`LogChange`) in the write of the action of the flow that makes the component begin again (A14, B6); read
  what `StoredForm::write` already puts in that write before you add to it. Do this for a component that
  starts empty, a first start included. The steps of a LOAD are step 12: a runner with a log refuses a
  component that loads its starting data (`Start` from its inputs or from a provider) with an error of its
  own type, and one test shows the refusal. A memory graph loads as today.
- A step in which a CHANGE of the index failed is a failed step, whatever the component answers (C6, S5):
  the runner sees each call of the index, rolls such a step back and fails only its component. So the store
  never gets a write with half a session. A read that fails is the component's to handle. This is one rule
  for a memory graph and a logged one: if a test that exists relies on a component that goes on after a
  failed change of its index, do not change it; name it in the report.
  To test it, give the scripted store ONE word more that makes the n-th change of an index fail
  (`components/scripted/src/state_store.rs`; name it like the words beside it), with a unit test there.
- `Moment::StepEnded` tells no time of a commit in a logged graph (the step ends when the flow took it, and
  its write goes to the store later). Change the type of that field so that it can say "none", and keep the
  time in a memory graph. The moment of a write is step 13.
- The notices and the delayed work are in the write of the step. The owner: the delay part "needs to write
  to the same transactional store as the query component" (`lib/spec/rules/decisions.md`, line 52; rule C10).
- The store gets one write at a time, and the next one when the first is called stored
  (`Flow::next_write`). Leave that as it is: several writes in one answer of the store is a later step.
- The files of this step, beyond the survey's list: what step 9 made for the line, `stored_form.rs` and its
  folder, `plan.rs`, `work/load.rs` (only the refusal of a load) and `lib.rs`.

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

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s7-10-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s7-10/`. While you work use `cargo check --locked -p drasi-graph-runner -p drasi-scripted-components --tests` and only the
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
  `cargo nextest run --locked -p drasi-graph-runner -E 'test(/one_write/)' --stress-count 20`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

What you built for each task, in one line each, and where the rows of the list of notices are, with why. The call site of a logged runner after your step, in at most ten lines of code. Each existing test whose assertion changed. What step 11 (the push and a reaction wait for the store), step 12 (the load) and step 13 (begin from a store) must know. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 200 minutes.
