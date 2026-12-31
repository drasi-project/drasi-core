# Stage 7, step 11: the two edges of a logged graph wait for the store

YOUR TREE IS A COPY: `<work>/.overhaul/trees/ve/drasi-core`
(no `.git`; nothing is committed and you commit nothing). Work, build and test ONLY there. Target:
`export CARGO_TARGET_DIR=<work>/.overhaul/targets/tb`.
Your name for messages and labels is `s7-11`. The primary agent is `main` (SendMessage, to: "main"). The
primary merges your files afterwards, so your report lists them.

Other engineers work in other copies at the same time:
- `s6-6` (stage 6, the switch) works in `lib/`. You change in `lib/` only what gives a plan its role (see
  "Decided for you"), and you name each changed line of `lib/` in the report.
- `g10a` (rule G10, part 1) may work in `graph-flow/`. You change no file of `graph-flow/`.
- Nobody else writes in `graph-runner/` or `components/scripted/` now.
- Steps 9 and 10 (the runner with a log; one write for a step) are IN your copy. Read
  `graph-runner/src/lib.rs`, `src/line.rs`, `src/world/on_the_line.rs` and `tests/runner/one_write.rs` first:
  they are newer than every other text about the runner.
In a file or folder of another engineer change only the lines that your work forces (do not reformat,
reorder or rename there), and name each such file in your report.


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

The drafter read the tree with step 9 and without step 10. Step 10 is IN your copy: check each line again.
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

**What step 10 made** (it is in your copy; `tests/runner/one_write.rs` shows it)
- In a logged graph one step of a component is one write. The flow decides first: a step that waits has
  changed nothing and keeps its session. The write has the session, the rows of the flow, the state and the
  notices. A push is one write with the state of its source, its position and what a transform remembers.
- The session belongs to the line once the flow has the step. The next `begin` of that component waits
  until the write is applied; the other components go on.
- `ComponentPlan::state` is an `Option`. A logged runner refuses a plan with a store of its own
  (`RunnerError::HasItsOwnStore`) and a component that loads (`RunnerError::LoadsIntoALog`).
- A push still returns when its write is on the line, and a reaction still takes a record at once: your step.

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
   a call of the controller. `Event::Ready` comes once, with the place. Make it a wait
   that names its cause, so that a later step can add a second cause (rule G10, part 2, comes after you).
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
- **The plan says the role.** `ComponentPlan::new(id, name, role, ports)`, with the `Role` that
  `ComponentObject::role` answers. The flow is told from the plan when the component is added. `Runner::built`
  refuses an object whose role is not the role of its plan, in a memory graph too, with an error of its own
  type. In `lib/` the plan gets the role of the node (`lib/src/graph/component_stores.rs`, `plan`, and its
  caller): change only those lines there.
- **A reaction that begins while its senders go on (A15).** It is asked again at each answer of the store,
  FIRST: before the rest of a call goes on and before any other component is woken. And while the store is
  the ONLY cause for which it cannot begin (`Reason::SenderNotStored`), its senders put no NEW write on the
  line: a push, a step or a notice of such a sender waits for the store, as at a full line, and is woken as
  the others are. The rest of a call that the graph has already taken still goes on. So the reaction begins
  after at most the writes that were on the line, also under a source that never pauses. This is a wait for
  the store, never for a reader (S3): it ends with the answers of the store, whatever the reaction does.
  Hold nothing for any other cause, and nothing in a memory graph. Correct the text of `on_the_line.rs` that
  says how a reader that begins misses no record.
- **A push that the graph took is answered by the store alone.** When its component stops or leaves the
  graph while it waits, it still waits, and answers `Ok` when the store has its write and
  `PushError::Store` when the store failed. Never `NotRunning` for a push that the graph took: its record is
  in the graph. `Runner::close` gives the log every step first (its doc says so), so each such push has its
  answer before `close` returns. Check what `accept` of the flow answers for a source that left since.
- **The watcher.** `Moment::Pushed` stays the moment in which the graph took the push, and its `Sent`
  moments follow it. A push that the graph took and whose store then failed tells nothing more: the failed
  store is told once, as today. `PushRefused` with `Refusal::Store` stays for a push that comes after the
  failure. No new moment (the moment of a write is step 13). The end-to-end time counts from `Pushed`.
- **The hidden sender of notices is accepted too**: the runner calls `accept` for each of its writes at the
  answer of the store, so the counts of the flow are those of the model. Nobody waits for it.
- **A turn after a wait of L6.** A push that waited for the store (L6) gives the turn once more
  (`gives_a_turn`) before it goes on, in a logged graph only: the answer that ended its wait is the one
  that made the record ready for a reaction. It is a help and no wait for a reader (S3).
- **A15 for a load is step 12.** Leave `RunnerError::LoadsIntoALog` as it is.
- **Speed.** A source that awaits each push now has one push on the line at a time. That is the rule (L3);
  do not put several writes in one answer of the store. In a memory graph the path of a push and of a step
  gets no new lock, allocation or `await`: say in the report what each of them got.
- **Order.** Rule G10, part 2, changes `settle` and `begins` after you. Keep your change of them small.

## Not in this step

- A component that loads in a logged runner: it is still refused with
  `RunnerError::LoadsIntoALog`. Loads, erasure, complete restart: 12.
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
- `a15_a_reaction_begins_under_a_sender_that_never_pauses`: `stepsBehind` 1 and 3, pushes beside the test;
  it is Ready after the writes that were on the line, and the pushes that waited go on after it.
- `a15_a_sender_is_held_only_while_the_store_is_the_cause`: no hold in a memory graph, none for another cause.
- `l3_a_push_is_answered_by_the_store_after_its_component_stopped`: `Ok`, and after it left the graph too.
- `l3_an_object_of_another_role_than_its_plan_is_refused`: with a log and without one.
- `l3_a_notice_sender_is_accepted_too`: the counts of the flow after a notice.
- `l6_a_reader_gets_a_turn_after_the_wait`: only if it can be shown without a sleep; say so if it cannot.

## Rules of the work

- Everything is a breaking change: no backward compatibility, no migration, no deprecation, no adapter, no
  alias. No model, property or rule changes, and no file under `lib/spec/` except
  `overhaul/deleted-tests.tsv`. Do not edit `plan.md`, `choices.md`, `status.md`, `call-sites.md` or a
  document for people. `lib/AGENTS.md` and the root `AGENTS.md`: correct each sentence that names something
  you changed or removed, in the same change.
- Builds: `. "$HOME/.cargo/env"`; `cd` first; zsh does not split unquoted variables. Time every run:
  `export DRASI_OVERHAUL_LOG_DIR=<work>/.overhaul/log` and
  `python3 lib/spec/overhaul/timed.py --label s7-11-<what> -- <command>`. Script files of your own go in
  `<work>/.overhaul/scratch/s7-11/`. While you work use `cargo check --locked -p drasi-graph-runner -p drasi-scripted-components --tests` and only the
  tests of the files you touch. If a run's wall time is more than three times its processor time and no
  test in it waits on its own limit, tell `main` at once.
- `make check-code-names` cannot run in a copy: no "native", "legacy", "ordinary" in code; no "sink",
  "consumer", "computation" in identifiers.
- No test passes by trying again or by a fixed sleep. A test is deleted only for a reason this brief gives,
  with one line in `lib/spec/overhaul/deleted-tests.tsv` (read its header and its list of causes). Never
  weaken a test: where an assertion must change, say in the report which and why.
- Unused code: the lint run refuses it (warnings are errors). Add no `allow`; delete what loses its last user.
- Once at the end (take the numbers before you start from one run of the same test command):
  `cargo nextest run --locked -p drasi-graph-runner -p drasi-scripted-components -p drasi-graph-flow -p drasi-lib --no-fail-fast`,
  `cargo clippy --locked -p drasi-graph-runner -p drasi-scripted-components -p drasi-lib --all-targets -- -D warnings`, `cargo fmt -p drasi-graph-runner -p drasi-scripted-components -p drasi-lib -- --check`,
  `cargo test --locked --doc -p drasi-graph-runner`, `cargo check --locked --workspace --tests`,
  `python3 lib/spec/overhaul/rule_tests.py`. The new tests 20 times in a row:
  `cargo nextest run --locked -p drasi-graph-runner -E 'test(/edges/)' --stress-count 20`.
- Never start TLC, `check.py` or `mutants.py`. Commit nothing, push nothing, install nothing, no `sudo`.

## Report (final message, at most 30 lines)

What you built for each task, in one line each. The call site of a plan with its role and of a push that waits, in at most ten lines of code. How a sender is held while a reaction begins, in three lines. Each existing test whose assertion or shape changed (task 10), with why. What step 12 (loads, erasure, complete restart), step 13 (begin from a store) and rule G10, part 2 (a second cause for the wait of `settle`) must know. Tests: changed, deleted (each has its tsv line), new. Each file of another engineer that you
changed. Three lists for the merge: changed, added, deleted (also as a file, one path on each line, in your
scratch folder). The summary line of each final run. Say plainly what
you could not confirm.

Budget: 200 minutes.
