# Stage 7, step 11: the two edges wait for the store

## What this step is
Running example: the source `orders` sends to the query `big-orders`, which sends to the reaction `email`. The
graph is logged. Its store is `disk`, and `disk` may be some steps behind the graph (`stepsBehind`).

**Today** (steps 9 and 10). Each step is one write on the line. A push of `orders` returns when the graph has
it, and `disk` can still lose it. `email` gets a record that `disk` does not have, so a mail can go out for an
order that a crash takes back. The wait of rule L6 is there already.
**The design.** The model is `lib/spec/lcg.qnt`.
- L3, the source: the action `accept`. `orders` hears "accepted" for a change only when `disk` has it.
  Properties `aChangeIsAcceptedOnlyWhenDiskHasIt` and `noAcceptedChangeIsTakenBack`.
- L3, the reaction: the action `take` with its guard `mayTake`. `email` is given a record only when `disk` has
  it. `big-orders` never waits for this. Property `aReactionIsGivenOnlyWhatDiskHas`.
- A15: `mayTakeItsPlace` in `begin`, `openStreams` and `finishLoad`. A reaction takes its position only when
  `disk` has every step of each sender (`diskHasAllOf`: epoch, steps, phase and the ends of its ports).
- L6: `waitsForDiskToPush` in `create` and `process`, `aReduceWouldDropWhatDiskLacks` in `resize`. Property
  `aReaderLosesItsPlaceOnlyForWhatDiskHas`.

**This step makes** the runner follow L3 and A15, and shows L6 by tests. **The next step** (12) makes loads,
the erasure and the complete restart one write each on the line. Step 13 starts a runner from its store.

## What is there
Read in the tree with step 9 and without step 10. Check each again after step 10.
**The flow core, `graph-flow/src/`, has all the rules.** I found nothing to change there.
- `graph_flow.rs`: the logged `add_component(definition, is_reaction)`, and `accept`, which goes on also while
  the flow has not followed a component.
- `log.rs`: `Logged::accept_next` counts for each source, not for each change. It is refused with
  `NothingToAccept`, with `LineIsFull` while an action is between its two halves, and after a failed store.
- `flow.rs`: `take` answers `Reason::RecordNotStored`. `next_to_take` answers only None and does not say that
  the store is the cause. `begin`, `open_streams` and `finish_load` answer `Reason::SenderNotStored`.
- `action.rs`: `Reason::waits_for_the_store` is true for these two, `LineIsFull` and `WouldDropUnstored`.
**The runner, `graph-runner/src/`**
- `world/flow.rs`: `Flow::add_component` says `false` for each component ("no reaction is told of here yet").
  Nothing in the runner calls `accept`.
- `plan.rs`: `ComponentPlan` has no role. The object has one (`ComponentObject::role`), and it comes later, at
  `Runner::built`. The ports do not tell the role: a continuous model may have no OUT port too.
- `side.rs`: `Side::push` checks, waits in `gives_later` until `World::can_push` (room on the line, and L6),
  calls `World::push`, and returns at once. `Side::resize` waits for each answer of the store and asks again.
- `world.rs`, `begins`: `self.flow.begin(at)?`. `SenderNotStored` would be an error of the whole `settle`.
- `world.rs`, `next`: when `next_to_take` gives None it tries `hold` or `finish_drain`. Both are refused, and
  it returns `Next::Wait` WITHOUT `waits_for_the_store(at)`. So with task 1 alone nobody wakes `email`, and a
  drain of it never ends.
- `world/load.rs`: `begins_to_load` knows only `Reason::SenderHasNoState`; `finish_load` knows no refusal.
- `world/on_the_line.rs`: `World::stored(number)` calls `flow.store`, then `goes_on` (the `Rest` of calls),
  and then wakes the components that wait. At `stepsBehind` zero `goes_on` can begin a new action, and an
  `accept` after it is refused. `line_now` counts `waiting` from the mark `waits_for_the_store`.
- `world/notices.rs`: the hidden sender of notices is a source of the flow. So a notice to a reaction waits
  for `disk` too, and A15 looks at this sender too.
- `world/idle.rs`: `has_work` says yes while `disk` does not have every step.
- `watch.rs`: `Moment::Pushed` is told when the graph has the push. `PushRefused` has `Refusal::Store`.
**The contract, `components/contracts/src/contract/`**: the doc of `GraphSide::push` already says "in a logged
graph, when the store has it, Rule L3". `PushError::Store(Error)` is there. A push with no changes and a state
value reaches `GraphSide::push` as every other.
**DrasiLib**: `lib/src/graph/component_stores.rs`, `plan`, makes each plan from ports and flow settings. Its
callers are in `lib/src/graph/engine/controller/data_flow.rs`; `follow_graph` there has the node of each.
**Tests**: `tests/runner/logged.rs` (20 tests). `Logged::pushes_beside` sends one push after the other.

## Tasks
A memory graph keeps its behaviour, its speed and its tests. All of this is for a runner with a log.
1. **The flow knows each reaction** (L3). It is told when the component is added, and when `World::replan`
   adds it again. A logged runner never runs an object with the role Reaction that the flow does not know as
   one, and the other way round: a mismatch is refused. The hidden sender of notices is none.
2. **A push returns when `disk` has it** (L3, `accept`). Each push waits for the write of its own `create`.
   Two pushes of `orders` at the same time each get their own answer. A push with no changes that stores a
   value is a write, and waits too. `accept` of the flow is called once for each `create`, in order, when the
   store has answered and before the rest of a call goes on. No push returns `Ok` without its `accept`.
3. **A refusal comes at once** (F3, C3, C6). A push that is refused never waits for the store to say so. One
   that passes the checks and then needs room waits, and is checked again after it, as today.
4. **A push whose future is dropped** leaves a whole step or nothing. Dropped before the graph has it:
   nothing. Dropped after: the record reaches each reader once, and its `accept` is counted. The next push
   still gets the answer for its own write.
5. **A push whose store fails** returns `PushError::Store` with the cause of `RunnerError::StoreFailed`, also
   when the graph had taken it. No component is Failed. No push waits for ever.
6. **A reaction waits for the record and is woken** (L3, `mayTake`). When the store is the only cause that
   `email` cannot take its next record, `email` is marked as waiting for the store, `LineNow::waiting` counts
   it, and the next answer wakes it. The same during a drain, when a sender has ceased (S1), and for a notice.
   A drain ends only after the reaction has processed these records: `drainIsOver` does not look at `disk`.
   `big-orders` takes the same records at once.
7. **A reaction that starts empty waits for its senders** (A15, `begin`). `SenderNotStored` is a wait and no
   error: the other components go on, and the reaction is asked again after each answer of the store, without
   a call of the controller. `Event::Ready` comes once, with the place. Use the way in which rule G10, part 2,
   makes a wait of `settle`, if it has landed. When G10 and A15 both hold it back, G10 is the cause.
8. **L6 needs no new code, only proof.** Step 9 made all three waits: a push, a step and a reduce. Check that
   all three still ask before anything changes after step 10, and add the tests below.
9. **What others see stays true.** The watcher hears each moment once, also after a wait. `Runner::idle` does
   not return while a push or a reaction waits for `disk`. `Runner::close` leaves no push without an answer.
10. **The tests that relied on the early answer.** Some tests of `logged.rs` hold the store and await a push.
   They now send it beside the test. A test for L2 or L6 needs pushes at the SAME time: one after the other
   would now show L3. Keep what each test shows, and name each changed one in the report.
11. **The texts.** `lib.rs`, section "A logged graph" (what waits for the store), the docs of `side.rs` and of
   `Moment::Pushed`, the root `AGENTS.md` and `lib/AGENTS.md`: true after this step.

## Decided for you
- "a source's push is answered "accepted" only when the store has it, and a reaction is given a record only
  when the store has it (L3, A15). A push that would drop a record that the store does not have waits for the
  store (L6)." (`plan.md`, 7.3)
- "In a logged graph it returns when the store has the record." "A push of an empty list sends nothing and
  still stores the value." "A push that is dropped while it waits for the store may be on the buffer. Tell an
  outside caller that the result is not known." (`call-sites.md`, section 1.1)
- "Stored" is the word of the store: "stored through write n" (choice 54). Between the two halves of an action
  the flow refuses every action, and "accepted" too (choice 53).
- "What a source was told is not kept. In a new process a source has pushed what the store has (L3)." (choice
  54). So nothing of `accept` goes to the store.
- The wait of L6 follows the size of the buffer (register line 91). It is no wait for a reader (S3).
- One write at a time goes to the store. Several in one answer is a later step (`plan.md`, stage 7).

## Not in this step
- A component that loads in a logged runner: it is still refused with
  `<STEP-10: the error for a component that loads in a logged runner>`. Loads, erasure, complete restart: 12.
- A start from the store and what a reaction gets again after a crash: 13. DrasiLib with a log: 15 and 16. In
  `lib/` change only what a plan needs to say the role.
- A change of a model, a property or a rule, or of `graph-flow/`. If you need one, stop and tell `main`.

## Tests
New file `graph-runner/tests/runner/edges.rs`, over the scripted store. Each holds the store; none sleeps.
- `l3_a_push_returns_when_the_store_has_the_record`: at `stepsBehind` 0, 1 and 3 (`accept`).
- `l3_two_pushes_at_once_are_each_answered_for_their_own_write`: the first returns, the second still waits.
- `l3_a_push_of_nothing_with_a_value_waits_too`: a write with no record (L3, C6).
- `l3_f3_a_refused_push_is_answered_at_once`: while the store is held and the line has room.
- `l3_a_push_whose_answer_is_cut_leaves_a_whole_step`: the record comes once, and the next push is answered.
- `l3_a_push_fails_when_the_store_fails`: `PushError::Store`, and no component is Failed.
- `l3_l4_a_crash_loses_no_push_that_was_answered`: the log is opened again (`noAcceptedChangeIsTakenBack`).
- `l3_a_reaction_gets_a_record_only_when_the_store_has_it`: `big-orders` gets it at once, `email` later.
- `l3_f2_a_drain_of_a_reaction_ends_after_the_records_that_waited`: the stop returns, and nothing hangs.
- `l3_s1_a_reaction_behind_a_stopped_sender_still_gets_what_it_had_sent`: it is woken by the store.
- `l3_a_notice_reaches_a_reaction_only_when_the_store_has_it`.
- `l3_a_reaction_that_the_flow_does_not_know_does_not_run`: task 1, also after a replan.
- `a15_a_reaction_that_starts_empty_waits_for_every_step_of_its_sender`: one `Event::Ready`, no error.
- `l6_a_push_that_would_drop_an_unstored_record_waits`: pushes at the same time, buffer of one and of two.
- `l6_a_step_that_would_drop_an_unstored_record_waits`: a step of `big-orders`.
- `l6_s8_a_smaller_buffer_waits_for_the_store`: `resize` returns after the answer.
- `l6_s3_a_slow_reader_does_not_hold_the_sender`: `disk` has everything, `email` is in error, no wait.
- `m1_a_push_in_a_memory_graph_returns_when_the_graph_has_it`: a slow reader changes nothing.

## Open points for main
1. **A reaction that begins while its sender goes on** (A15). With `stepsBehind` above zero, a source that
   never pauses can always have a step on the line, so `email` may never begin. The model shows progress for
   finite changes only. (a) `orders` goes on, and `email` is asked after each answer: as the separate `begin`
   of the model. (b) Everything waits until `disk` has all, by `Rest::Settle`: it keeps the text of
   `on_the_line.rs` "a reader that begins misses no record that is pushed after its start (B1)". But the start
   of one reader then holds every sender, and it can lock: `diskHasAllOf` compares the phase, and a sender
   that loads cannot end its load meanwhile. Task 7 is written for (a); that text must then change.
2. **How the plan learns the role** (task 1). No source decides it. The survey says: the plan says "edge", and
   the role decides. (a) The role in `ComponentPlan::new`. (b) A field with a default: it can be forgotten,
   and only the check at `Runner::built` finds it. (c) Only the object's role: too late, `add` comes first.
3. **A push that waits when its component stops, leaves the graph, or the runner closes.** `accept` has no
   guard on the switch or the state, so `Ok` after the answer is allowed. (a) It waits for the store and says
   `Ok`. (b) `NotRunning` at once, though the graph has the record. The call sites tell only of a drop.
4. **What the watcher hears of a push whose store fails after the graph took it.** Today's moments give
   `Pushed` and then `PushRefused` with `Refusal::Store`. (a) Both. (b) Only `Pushed`. (c) `Pushed` only when
   stored: then its `Sent` moments come before it, against its doc. The same question for the end-to-end time:
   it counts "from when the graph accepted the push" (`choices.md`), and with L3 that has two meanings.
5. **Is "accepted" counted for the hidden sender of notices?** For the flow it is a source, and
   `whenNothingMoreCanHappenTheWorkIsDone` wants each change of a source accepted. No person waits for it. (a)
   The runner accepts for it too. (b) It stays uncounted, and the property does not hold for it.
6. **A15 for a load.** The survey puts `a15_a_reaction_waits_for_the_store_before_it_loads` here, but step 10
   refuses loads until step 12. Suggested by the order of the plan: it goes to 12, for `open_streams` and for
   `finish_load` with a provider.
7. **A turn for the readers after a wait of L6.** `gives_a_turn` is asked once, before the wait. With a buffer
   of one, `email` can lose its place right after the answer that made its record ready. The models allow it
   (S3). (a) Leave it. (b) Give the turn again after the wait.
8. **The price of L3, to tell the owner**: a source that awaits each push has at most one push on the line. So
   its speed is one answer of the store for each push, until several writes share one answer.
9. **Survey and code disagree.** The survey says that no call waits for the store and that a refused reduce is
   a fault; step 9 changed both. It names `side.rs`, `plan.rs` and `world.rs`; the step also needs
   `world/on_the_line.rs`, `world/flow.rs` and `component_stores.rs` with its caller in `lib/`.
10. **Not checked, because step 10 is in work**: where the entry of the line gets its state and notices, and
   the shape of `World::push` after it. Rule G10, part 2, changes `settle` and `begins` too: which is first?
