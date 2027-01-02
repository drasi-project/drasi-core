# Decision 109 in the code: a request says how its change stops components

STEP 109-code: with `.stop_at_once()` on a request, what its change stops ends its work at once. With
`.drain_then_stop()`, and without a word, it finishes its work first, as today, and from now on tests hold that.

Written by reading only: nothing was built or run for it. "(ran)" marks what the primary ran on 2026-12-31.

**Brought to the day, 2027-01-01, 16:00. This block counts over the text below it.**

- Part 1 is done (ab8e3b674). Its two ignored tests run with the step 109-flow. Next is **part 2**, after 107-code and in the
  same copy; the words are on the page (`call-sites.md`, 1.9, 3.1, 3.2 and question 40).
- All names below are in the code of 8c2d96acc, but for one: `unbuilt_erasures` leaves with 8.2-erase. What an earlier
  program has left to be erased has no connection and does not start, so there is nothing to drain: "A new process" below
  is answered, and the test `lg4_p5_a_new_process_has_nothing_to_drain` of part 3 is not needed.
- Who works beside part 2: the put-back in `open_change.rs` (so leave it alone: it is part 3), and the parts 2 and 3 of stage
  7, step 16b, in `data_flow.rs`. 109-flow has its own three lines for a component that leaves (`reconcile/execute.rs`,
  `operations.rs`, `data_flow.rs`).
- The long random runs are the primary's, and part 4 goes into the one step of random runs at stage 8. Part 2 has 120
  minutes; its tasks 4 and 5 are the ones to leave when the time is short. The copy, the environment file and the two tools
  (`timed.py`, `repeat.py`) are as in the other briefs of this day, and each new test runs 50 times with 16 at once.
- A fault that you meet beside your tasks is one line in your report.

It has four parts, one after the other, each for one worker. Do only the part that you are given. Each part leaves all
tests green.

| Part | What | Its tests |
|---|---|---|
| 1 | The tests that hold drain-then-stop, before anything changes | 8 |
| 2 | The words, what `preview` says, and the plain stop inside one pass of the graph: what is removed, its readers, the user of a resource that leaves | 13 |
| 3 | The plain stop where a new object takes the place of the old one: best effort, all-or-nothing, the put-back. The child instance of an isolation group, a new process, the replay of the unit model | 8, and the replay a second time |
| 4 | The random runs draw the words | 7 random runs, and a small test for each check |

Between the parts 2 and 3 a component that gets a new object still drains, also with `.stop_at_once()`. The
documentation of the word says so after part 2, and part 3 takes that sentence out.

**Part 1 comes early**, between the steps 8.2-open and 8.2-name: the steps of plan 8.2 that follow change how a removal
is carried out, and until then no test holds what it does today.

The parts 2 to 4 come after the steps of plan 8.2 up to 8.2-wider and after 107-code, because they change the same files,
and after the models of the decisions 109 to 111 are accepted and checked. They come before stage 7, step 16b: here the
graph keeps its data in memory. Look at each place again before you write: the steps before this one have changed it.

You work in the one checkout, `<checkout>`, branch `main-cg`. You are the only writer of code in it. Nothing is
committed: never run `git commit`, `stash`, `checkout`, `reset`, `clean` or `worktree`, and leave every change that is
not yours, also the ones of the step before. The primary may edit files under `lib/spec/` meanwhile: leave them.

Begin every shell command with

```sh
source <files>/overhaul-env.sh
cd <checkout>
export CARGO_BUILD_JOBS=10 NEXTEST_TEST_THREADS=10
```

Run every cargo command and every loop of runs through
`python3 lib/spec/overhaul/timed.py --label <label> -- <command>`. One cargo command at a time.

## Read first

- `lib/spec/AGENTS.md`, all of it, and `lib/spec/overhaul/plan.md`, sections 2, 3.4 and 3.7.
- The lines 109, 108 and 2 of `lib/spec/rules/decisions.md`. The owner's words count over everything on this page.
- P5, P6, P7, A11, G4, G5, UF2 and LG4 in `lib/spec/rules/computation-graph.md`, and the rules 15, 18, 21, 34, 54, 61
  and 62 in `lib/spec/rules/drasilib-as-a-unit.md` ("unit" below).
- `lib/spec/component_state.qnt`: P3 and P5 in the head, and "Drain-then-stop (P5) is not a difference", which says how
  the steps of the code are the steps of the model. `lib/spec/unit_change.qnt`: `way`, `retire`, `switchStop` and
  `buildAgain`.

Below, `controller/` is `lib/src/graph/engine/controller/`, and `runtime/` is `lib/src/management/runtime/`.

## The rule

`orders` -> `big-orders` -> `email`. `big-orders` works on order 3, and the orders 4 and 5 wait for it. `email` works on
the result of order 1, and the result of order 2 waits.

| The request | `big-orders` | `email` |
|---|---|---|
| `remove_component("big-orders")` | finishes 3, 4 and 5. Its `stop` is told `Drain` | gets all five results. Then its `stop` is told `Drain`, and it is Blocked |
| the same with `.stop_at_once()` | its step on 3 is cut, and its `stop` is told `Abort`. 3, 4 and 5 are lost | its step on 1 is cut, and its `stop` is told `Abort`. The results 1 and 2 are lost. It is Blocked |
| `update_component("big-orders", ..)` with a setting that needs a new object | the old object finishes 3, 4 and 5, and the new one goes on with 6 | is not stopped |
| the same with `.stop_at_once()` | the step on 3 is cut. The new object does 3, 4, 5 and 6, so nothing is lost | is not stopped |

- The word holds for every component that the change stops: one that is removed, its readers, one that gets a new object
  or begins again, and one that loses a part that it was built with (unit 62).
- With drain-then-stop, a reader of several removed components runs on until the last of them has finished.
- A `stop` that runs keeps its way, and so does its retry. A put-back stops in the way of its change.
- After a failure a `stop` is told `Abort` with either word. A stop by a person, a stop of the instance and a shutdown
  drain.

## What is there (read, if not marked)

- **Drain-then-stop** (ran). `email` got every result of a removed `big-orders`: in a best-effort change, in an
  all-or-nothing one, and when `orders` left with it. Part 1 is done: seven tests in
  `lib/tests/management/how_a_change_stops.rs` hold that. Two more are ignored there: a reader of two removed senders
  loses what the one sends that finishes last. The flow core repairs it (S1 for a sender that leaves), in a step of its
  own after the models; then the two tests run. Before part 1 no test held any of it. These hold parts of it:
  `p5_g5_t3_a_producer_goes_and_comes_back` (the removed one is a source, so only its reader has work),
  `u5_g4_a_removed_reader_gets_everything_up_to_its_removal`, `uf1_a_switch_drains_first`, and
  `g4_g6_a_drain_that_reaches_its_limit_does_not_stop_the_change` (a new object, and no removal).
- **One pass of the graph.** `execute_reserved` (`controller/reconcile/execute.rs`) calls `pause_reconciliation`
  (`controller/reconcile/waits.rs`) for each component that it stops, one after the other, in the order of the graph. It
  asks with `Ask::Stop(StopMode::Drain)`. At the limit `cleanup_timeout` it asks with `Abort`, and the change goes on.
  After all of them come the hooks `stop` and `dispose`, readers first (`stop_instance`).
- **A new object beside the old one** is not part of that pass. It is built first. Then `advance_exchange` and
  `begins_to_stop` (`controller/switch.rs`) stop the old one: `Stops::Drains(until)`, and at the limit `Stops::IsCut`
  with `Abort`. An all-or-nothing change and its put-back go the same way.
- **What `stop` is told** (`controller/launch.rs`): `Abort` after a failure (`stop_aborts`), for a damaged object, and
  when the work was cut (`was_cut` in `controller/data_flow.rs`). Else `Drain`. That stays until a `stop` has succeeded,
  so a retry is told the same.
- **The runner needs no change.** Asked with `Abort` it ends the step at once, and its record comes again to the next
  object: `g4_a_stop_with_abort_ends_a_drain_that_goes_on` and
  `uf2_g6_a_new_object_that_keeps_the_data_goes_on_and_so_do_its_readers` in `graph-runner/tests/runner/`. So the plain
  stop is what a drain does today when it reaches its limit, only from the beginning.
- **`controller/drain.rs` stays as it is.** `advance_drains` is for the stop of a person, of the instance and the
  shutdown.

## The words

1. `ChangeRequest::drain_then_stop()` and `ChangeRequest::stop_at_once()`, in `lib/src/management/request.rs`. Of the
   two the last one counts, as with `best_effort` and `all_or_nothing`.
2. The same choice as one value, for a host that reads it from data. It lives beside `ApplyMode` in
   `lib/src/management/apply.rs` and is exported with it:

   ```rust
   #[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
   #[serde(rename_all = "camelCase")]
   pub enum ChangeStop { #[default] DrainThenStop, StopAtOnce }
   ```

   `ApplyOptions` and `RequestOptions` get `change_stop: Option<ChangeStop>`, beside `change_mode`. None leaves the
   words as they are. Its written form is `drainThenStop` or `stopAtOnce`, as `ChangeMode` has `allOrNothing`.
   `ChangeMode` is in `drasi-contracts` because the journal has it. This choice is not stored, so it is not there. It is
   not `StopMode` either: that is what one `stop` is told, and a failure changes it.
3. Every kind of request takes the word, because each goes through `RequestOptions::request_mode`: a full and a partial
   definition, a removal, an addition, an update, a snapshot, a host's own components, an object of the program, a
   results view, and making values permanent. `RequestMode` (`lib/src/management/runtime.rs`) carries it. What DrasiLib
   changes by itself (`RequestMode::default()`) drains. `withdraw` takes no word.
4. The documentation of `stop_at_once` says what is lost, and three things more:
   - It says how a component stops, and not when. A new object is built before the old one stops, and an all-or-nothing
     change removes last.
   - A step that was cut comes again when the component keeps its data. So what it did outside the graph can happen
     twice: `email` has sent the mail for order 1 when its step is cut, and its next object sends it again.
   - A later request does not hurry a stop that runs. Only its limit, `cleanupTimeoutMs`, ends a drain.

**For the page `call-sites.md`** (the primary puts it there before part 2). Section 3.2, after `.all_or_nothing(..)`:

| Word | What it says |
|---|---|
| `.drain_then_stop()` | What the change stops first finishes the records that wait for it. This is the default. |
| `.stop_at_once()` | What the change stops ends its work at once. What waits for a removed component is lost, and so is what its readers had not processed of its output. A component that keeps its data loses nothing. |

Section 3.1, after the text on a removal:

```rust
core.remove_component("big-orders").await?;                  // `email` first gets every result that is on the way
core.remove_component("big-orders").stop_at_once().await?;   // both stop now, and those results are lost
```

Section 1.9, the row `stop`: "After a failure, and when a change says stop, there is no drain."

## Where the way lives

In the model each component has its way, and the last definition that changed the component says it (`way` in
`unit_change.qnt`). Its inputs are a part of its definition.

- **Best effort.** `Driver` (`runtime/driver.rs`) keeps the set of the components that stop at once, here `at_once`.
  When a change is accepted, the components that it changes go into the set with `.stop_at_once()`, and out of it
  without. These are the components whose entry it adds, changes or removes, that a directive names, or that use a
  resource which it changes or removes. `Basis::touched_by` is nearly that, but it also has the sender of a new
  connection: a change that adds `audit` as a reader of `orders` says nothing of how `orders` stops.
- An entry goes when its change is carried out: the component has left, or a pass has committed and no update and no
  directive of it is left.
- **All-or-nothing.** `OpenState` (`runtime/open_change.rs`) keeps the way of the open change. When the change ends as
  applied, what it still has to remove goes into `at_once`. A put-back puts nothing there. A removal from before the
  change can be carried out while the change is open (8.2-open), and then in its own way.
- **Noted before the write**, as `look_at` is in `commit_prepared`: `adopt_committed` finds the acceptance later when
  the answer of the store was lost. It is dropped when the revision has not moved.
- **To the graph.** `Command::ReconcileComponents` and `ReconciliationPreview` carry the set, and `execute_reserved`
  takes it over as it does `delete_owned_resources`. For a new object, `ComponentUpdateExecution`
  (`lib/src/graph/engine/specification.rs`) carries the way, so an older update that still waits keeps its own.
  `ToOpen` and `OpenChange` carry the way of the whole change.
- **Two accepted changes in one pass.** That happens when the first pass did not commit. Change 5 removes `returns`, and
  the `stop` of `returns` fails with an error that can pass (`waits_for_a_clean_up`). Change 6 is accepted meanwhile,
  and the next pass carries out both. So the way is kept for each component, and not for the pass.
- **It is not stored.** The same request ID with the other word gets the first answer, and the first word counts
  (question 1). `has_the_mode` compares only best effort with all-or-nothing, and the journal has that.
- **A new process** that finds a removal has nothing to drain: `unbuilt_erasures` (`runtime/update_planning.rs`) brings
  the component back without a start, and the next pass erases it. So both ways are the same there. An open change is
  put back, as today.

## The plain stop, place by place

| Part | Who | Today | With `.stop_at_once()` |
|---|---|---|---|
| 2 | a removed component that works | drains in `pause_reconciliation` | asked with `Abort` |
| 2 | its started readers | drain after it | asked together with it, also when it is at rest or its own `stop` runs already |
| 2 | a reader of an OUT port that goes (P7) | drains | at once, when the change of its sender says so |
| 2 | one that stops and starts again on the object that it has, also in `finish_directives` (`DirectiveAction::Restart`) | drains | at once |
| 2 | the user of a resource that leaves or changes (P6) | drains, and is disposed before the resource | at once. One that keeps its data goes on with its next object |
| 3 | one that gets a new object beside the old one | `Stops::Drains` | `Stops::IsCut` and `Abort` from the beginning |
| 3 | a reader that is stopped for the switch of its sender (`readers_rest`) | drains | in its own way |
| 3 | the switch back, an added component that leaves with a put-back, one that a put-back builds again (decision 110) | drain | in the way of the change |
| 3 | what an all-or-nothing change removes | drains after the end of the change | at once, after the end of the change |

So the graph stops a component at once when it is in `at_once`, or when one of the senders that it loses in this pass
is, also when another of them still drains.

**The order with it.**

1. All that stop at once are asked together, before the pass waits for any of them. One that stops already is left
   alone.
2. The pass waits for these. Then it drains the others one after the other, in the order of the graph, as today.
3. Then the hooks `stop` and `dispose`, readers first, as today. No data moves any more, so that order holds for both
   ways.

**At once means before the other waits of the pass.** A pass first waits for the `stop` of each component that has
failed (`settle_failure_stops`, `stop_again`) and for each hook that runs at a component of the change
(`settle_operations`). A change removes `big-orders` and gives `audit` a new setting, and the `start` of `audit` takes
four minutes: `big-orders` would work on for four minutes. In the model it stops in the step that accepts the request.
So the removed components and their readers that work are asked first, at the top of the command
(`controller/event_loop.rs`). When the pass does not commit, they go on as after a drain that did not end
(`resume_quiescing`, `resume`), and the next pass asks again. The turn of an earlier change, and the children of
isolation groups, still come before it.

**A started component that has no work now**, for example a source whose `run` has returned, has nothing to cut, and its
`stop` would be told `Drain`. So the plain stop sets `stop_aborts` too. It does not for a `stop` that runs or is called
again, and it clears it when the stop is taken back.

## What a host reads

- **`preview`.** `change.erased_unread` lists the deleted connections whose reader stays and does not run. With
  `.stop_at_once()` it lists every deleted connection. For the removal of `big-orders` these are `orders` to
  `big-orders` and `big-orders` to `email`, also while both run. `Preview::loses` stays as it is: it speaks of the data
  of a component, and not of records on the way.
- **The journal, the receipt, `settled` and `status`** say nothing of the way: it is not stored, and the configuration
  that the change leads to is the same.
- **The log of the component** gets one line when a change ends its work at once (question 5).

## Part 1

1. **The tests**, in a new file `lib/tests/management/how_a_change_stops.rs`, with its line in `main.rs`. They must pass
   today. The kits are `lib/tests/support/scripted_instance.rs` (`stopped_with`, `entered`, `push`) and `flowing.rs`,
   the shop, where `all-orders` reads `big-orders` and `rush-orders`. Hold steps with `Script::hold_step`. Nothing
   sleeps.

   | Test | The script | What it shows |
   |---|---|---|
   | `p5_g5_a_removed_component_finishes_first` | the example | the first row of the table of the rule. `big-orders` is told `Erase`, and the cause of `email` is `NotInGraph` |
   | `u5_p5_a_removed_component_finishes_first_in_a_whole_change` | the same in an all-or-nothing change that also adds `audit`, whose `start` is held. More orders come while it is open | the removal is last (unit 34), and `email` has every result |
   | `p5_g5_a_sender_and_its_reader_leave_in_one_change` | `orders` and `big-orders` leave | `email` has every result |
   | `p5_g5_a_reader_of_two_removed_senders_gets_the_output_of_both` | the shop: both models leave. `rush-orders` has finished, and a step of `big-orders` is held with two orders behind it | `all-orders` runs on, gets three records of each, and has one `stop` |
   | `p5_g5_a_reader_of_a_removed_sender_and_of_its_reader_runs_on` | `joined` reads `orders` and `big-orders`, and both leave. `big-orders` is held | the same for the short cut: `joined` is not stopped when `orders` has finished |
   | `p5_p8_a_removed_component_whose_stop_fails_for_good_has_finished` | the example, and the `stop` of `big-orders` fails for good | `email` has all results and is Blocked. The cause is `CleanUpFailed` with the fix `Retry`. Order 6 reaches nobody. After the retry `big-orders` has left |
   | `p5_g4_a_drain_of_a_removal_that_reaches_its_limit_ends` | a short `cleanupTimeoutMs`, and the step of `big-orders` never ends | `big-orders` is told `Abort`. `email` finishes what it had got and is told `Drain`. The change is applied |
   | `p6_g4_a_user_of_a_resource_that_leaves_finishes_first` | `big-orders` uses an identity provider, which leaves (`Identity` in `answers.rs` is one) | it finishes its orders, is told `Drain`, and is disposed with `Keep` before the provider is closed |

2. **Show once that they can fail.** Write `Abort` for `Drain` in `pause_reconciliation`: each of the eight must fail,
   and the report says with what. Then put it back. A test that fails before that is a finding: stop and report.
3. **No repair here.** A reader whose new definition names another component goes on with its old object until its new
   one is ready (decided, point 4 at the end). The case of a name that goes to a kind with other ports, while the old
   component waits for its clean-up, has its test in the step 8.2-name (`plan-8-2-name-waits.md`, task 1).

## Part 2

1. **The words**, the value in `ApplyOptions`, and `RequestMode`.
2. **The driver** keeps the way and gives it to the graph ("Where the way lives").
3. **The pass** stops in the way of the change: the rows of part 2 in the table, in the order below it.
4. **Before the other waits.** If the time is short, this task goes to part 3 with its test.
5. **`preview`**: `erased_unread` in `runtime/apply.rs`.
6. **The documentation**: `remove_component` in `lib/src/lib_core/api.rs` (a reader "finishes what it had got"); `stop`
   in `components/contracts/src/contract/component.rs`; `StopMode::Abort` in
   `components/contracts/src/component/lifecycle.rs`; `erased_unread` in
   `components/contracts/src/configuration_change.rs`, with its schema (`DRASI_UPDATE_SCHEMAS=1` writes it); and the
   line of `lib/AGENTS.md` on the order of a reconciliation.

| Test | What it shows |
|---|---|
| `u5_a_request_says_how_its_change_stops` | No word, each word, both words in both orders, and `options` before and after a word. What `stop` was told says which one counted. The pattern is `u5_a_request_says_which_of_the_two_it_is` |
| `u5_every_kind_of_request_says_how_its_change_stops` | A full definition, a partial one with `remove`, `remove_component`, a snapshot and a host's own change: each removes `email`. Part 3 adds the kinds that stop only for a new object or a put-back: an update, making values permanent with `.replace(..)`, an object of the program |
| `p5_g5_a_removal_with_stop_waits_for_no_step` | The second row of the table of the rule. The held steps are never released, and the change is applied |
| `p5_a_reader_of_a_removed_component_at_rest_stops_in_the_way_of_the_change` | A person has stopped `big-orders`, and `email` still has two results. With stop it is cut. With drain it finishes them |
| `p5_a11_a_reader_keeps_its_place_at_its_other_sender` | The shop: `big-orders` leaves with stop, and two records of `rush-orders` wait for `all-orders`. It is two behind there before and after (`readers` of `component("rush-orders")`). It begins again only when `big-orders` is back (B7) |
| `p5_a_stop_that_runs_keeps_its_way` | A person stops `big-orders` in a held step, and then it is removed with stop. It is told `Drain` and finishes. `email` is told `Abort` at once |
| `p5_p8_the_retry_of_a_stop_keeps_its_way` | The first `stop` fails with an error that can pass. Both calls are told the same, once with each word |
| `p6_p5_a_user_of_a_resource_stops_at_once` | The last script of part 1 with stop. When the provider is there again, `big-orders` goes on with the order that was cut |
| `p7_p5_a_reader_of_a_port_that_goes_stops_at_once` | `big-orders` loses the port that `email` reads. The pattern is `u6_p7_a_reader_of_a_port_that_goes_is_blocked_and_does_not_hold_its_sender_back` |
| `p5_a_removal_with_stop_waits_for_no_hook` | Task 4, with the `start` of `audit` held: the step of `big-orders` is cut before that `start` ends. With drain `big-orders` goes on |
| `u2_a_repeated_request_with_the_other_word_gets_its_first_answer` | The same receipt, and the first word counts |
| `u2_p5_the_word_counts_when_the_answer_of_the_store_is_lost` | Beside `u5_a_change_whose_acceptance_was_not_answered_has_its_limit` (`runtime/tests/open_change.rs`) |
| `v1_a_preview_lists_what_a_stop_at_once_loses` | Both connections with stop, none without, and nothing is stopped. `a_preview_lists_the_unread_changes_a_stopped_reader_loses` stays as it is |

## Part 3

1. **A new object beside the old one.** `begins_to_stop` takes the way from the update of its switch. `switch_to` keeps
   the stop of an earlier switch that has begun, as today.
2. **An all-or-nothing change and its put-back.** `plans_for` and `plans_the_way_back` (`controller/open_change.rs`)
   give each update the way of the change. The passes of the apply and of the put-back stop in it too.
3. **The child instance.** `email` runs in the isolation group `edge`. `IsolatedShare`
   (`lib/src/management/isolation.rs`) gets the components of its group that stop at once (`share_of` in
   `runtime/isolated.rs`), and `DrasiLib::apply_operations` takes them as it takes the directives. Each instance stops
   its own components, and the children go first, as today. Only `Children` in `lib/tests/management/isolated_scope.rs`
   runs this. `components/instance-host` is not in the build until stage 9: name its place in the report.
4. **The replay of the unit model.** Each run a second time with `.stop_at_once()` on each request (`apply` in
   `lib/tests/management/unit_replay/driver.rs`): the same answers and the same states at rest, as the head of
   `drasilib_unit.qnt` says.

| Test | What it shows |
|---|---|
| `uf2_p5_a_switch_at_once_loses_nothing` | The fourth row of the table of the rule. `email` gets each result once and no hook. With `.begin_again("big-orders")` the orders that wait are lost (G6) |
| `p5_each_component_stops_in_the_way_of_its_own_change` | Change 5 removes `returns`, whose `stop` fails once, and gives `audit` a new object with drain. Change 6 gives one to `email` with stop. `audit` finishes its step, and `email` is cut. And with the two words the other way round |
| `u5_p5_a_whole_change_switches_at_once` | The steps of `big-orders` and `email` are held, and both get new objects. Both are cut, and nothing is lost |
| `u5_p5_what_a_whole_change_removes_goes_last_and_at_once` | `email` is removed. It works while the change is open, and is cut when that has ended |
| `u5_uf2_p5_a_put_back_stops_in_the_way_of_its_change` | The new `big-orders` is in a held step on order 4 when the change is withdrawn. It is told `Abort`, and the old object does order 4. With drain the new one finishes it. The pattern is `u5_uf2_a_switch_back_goes_on_where_the_new_object_stopped` |
| `u5_p5_an_added_component_leaves_at_once_with_the_put_back` | The change adds `audit`, which is in a held step when the change is withdrawn |
| `p5_a_child_instance_stops_in_the_way_of_the_change` | `email` in its child, once with each word. The pattern is `a_word_for_an_isolated_member_reaches_its_child` |
| `lg4_p5_a_new_process_has_nothing_to_drain` | The process ends after it has accepted the removal and before `big-orders` has left. The next one on the same store (`KeptStore`) erases its data and does not start it, once with each word |

## Part 4

It builds on `plan-8-2-wider.md`: the argument of `script` that says which words a script has, and its tests.

1. **The word** is drawn for each line that sends a request: one in three `.stop_at_once()`, one in six
   `.drain_then_stop()`, else none. Only new tests draw it, `p5_random_runs_with_both_ways_of_<graph>`, with 20 scripts
   of 60 lines. So the old seeds keep their scripts.
2. **The kit remembers** the word of the line for each component that the line can stop: each one with an edit, and the
   readers of each one that leaves. It remembers none when two lines since the last rest could have stopped it.
3. **The checks.** Each gets a small test that shows that it can fail, as in `plan-8-2-wider.md`. The checks of the
   states stay as they are: the state at rest does not depend on the word (unit 62).

   | What must hold | Rule |
   |---|---|
   | Each `stop` was told what its line said. After a failure it was told `Abort`, and for a stop by a person `Drain` | P3, P5 |
   | With drain-then-stop, when nothing is armed for it and its switch is on: a removed component that ran and reads a source has taken the last row from before the line. Each scripted reader of it that ran has the record that its last one caused (`RecordId::cause`) | P5, G5 |
   | With stop, after the line `Hold` on a removed component or on its reader, and with nothing else held: the change comes to its end before the line `Release` | P5 |
   | `each_record_comes_once_and_in_order` gets stricter: a record comes twice only after a `stop` that was told `Abort`, or after a command of the switch. Today each `stop` allows it | G4, A11 |

4. `TO_REACH` of the new tests names: a removal with each word while the component works, a new object with each word, a
   reader of two components that leave, and a component that no check could judge because of two lines.

## You may change

- Part 1: the new test file and its line in `main.rs`.
- Part 2: `lib/src/management.rs`; `request.rs`, `apply.rs`, `runtime.rs` and `runtime/` in `lib/src/management/`;
  `lib/src/graph/engine/`; tests in `lib/tests/management/`; and the documentation that task 6 names.
- Part 3: the same, with `lib/src/management/isolation.rs` and the unit replay.
- Part 4: `components/test-graph/tests/random_runs/`, and nothing else.

Never a model, a rules page, `call-sites.md` or `graph-runner/`. The new public names are the two words, `ChangeStop`
and `change_stop`, one field of `IsolatedShare` and one argument of `apply_operations`. No test that is there may change
its result: if one does, stop and report.

## Done means

| Label | Command | Must say | Today |
|---|---|---|---|
| `fmt` | `cargo fmt -- --check` | nothing | 3 s |
| `clippy-two` | `cargo clippy --locked -p drasi-lib -p drasi-test-graph --all-targets -- -D warnings`, in part 2 with `-p drasi-contracts` | no warning | 12 to 20 s |
| `lib-and-kit-tests` | `cargo nextest run --locked -p drasi-lib -p drasi-test-graph --no-fail-fast`, in part 2 with `-p drasi-contracts` | all pass | about 51 s |
| `new-tests` | each new test 20 times (`--stress-count 20`), and `repeat.py` with 400 runs, 24 at once | 0 failed | not known |
| `random-stress` | `stress.py` with 20 runs each: the seed 231 on Curbside Pickup, 252 on High Risk Containers, 1079 and 1256 on Getting Started with queries, 1249 on Getting Started | 0 failed | not known for 20 |
| `random-wide` | `stress.py` with 4 runs, 4 at once, 60 lines, 50 scripts, from the seeds 1000, 1050, 1100, 1150, 1200 and 1250, for each of the seven graphs. In part 4 also for the new tests | 0 failed | 6 to 14 s each |
| `conformance` | `python3 lib/spec/conformance.py` | passed, 0 known differences, 0 not allowed | 30 s |

`repeat.py` and `stress.py` are in `lib/spec/overhaul/`, and their first lines say how they are called. Build before
them: they take the program that was built last. The tests of the seeds are `g7_s3_c2_random_runs_of_curbside_pickup`,
`g7_s3_c2_random_runs_of_high_risk_containers`, `g7_s3_c2_random_runs_of_getting_started` and, with queries,
`g7_c2_random_runs_with_real_queries`.

Stop and report when you meet a choice that the rules do not settle, a test that you would have to weaken, or a warning
of `timed.py`. Stop after 90 minutes of wall time and report where you are. The report has the form of
`decision-107-code.md`.

## For the primary

**The size.** There is no run to measure it with. By the number of places part 2 is the largest. 8.2-answers, which
changed the same two layers, was 32 files and 2,577 new lines in three rounds, and the plan wants a step under 1,500
(section 3.5). So this is too much for one step.

**When part 3 is accepted:** the entry "A request has no word yet for how its change stops components" in
`component_state.qnt` goes, stage 9 of the plan gets a line for `components/instance-host`, and stage 7, step 16b gets
the plain stop as one more case: in a logged graph the store must have taken back the step that was cut before its
record comes again.

**Not confirmed:**

- All that is not marked "(ran)". Above all: that asking before the other waits leaves no component paused when a pass
  ends with an error; that nothing in a pass counts on the components stopping one after the other.
- That `conformance.py` sees no new change of a state. By reading, a plain stop takes the states of a drain: Quiescing,
  Quiesced, Stopping.
- How long a drain takes in the graph with a window, where a record can wait for the Graph Time. A drain that reaches
  its limit is told `Abort`, so two checks of part 4 need to know it.

**Decided by the primary** (2026-12-31; in `choices.md` when the step is done):

1. *The same request ID with the other word.* A host removes `big-orders` with the ID `r1`, and sends `r1` again with
   `.stop_at_once()`. It gets the first answer, and the first word counts, as with another time limit today. To refuse it
   would need the word in the store, and the rule says that it is not stored.
2. *What `erased_unread` lists.* `big-orders` is removed with stop. The list has `orders` to `big-orders` too, because
   what waits there is lost (line 109).
3. *Before the other waits of a pass.* `big-orders` leaves with stop while `audit` starts for four minutes. It stops now.
   If the way back of task 4 in part 2 needs more than `resume_quiescing` and `resume` have, stop and report: the other
   answer is that it waits, as every change does today, and then the documentation says so.
4. *A reader that gets another input in the same change.* A change removes `orders` and gives `big-orders` the input
   `returns`. `big-orders` works on with its old object until the new one is ready, as every component that gets a new
   object beside the old one, and then it stops in the way of the change. It is stopped before that only when a component
   that its new definition names is not in the graph, also because that one still waits for its name. So a reader with a
   second input goes on with that one while its new object is built, and does not lose its place there. The models do not
   say it, because no connection changes in the ones that stop a component.
5. *A trace for an operator.* The results 1 and 2 are gone. One line in the log of each component whose work a change
   ended at once, and nothing in the journal or the status.
6. *A step that fails in the drain of a removal.* `big-orders` is removed, and its step on order 4 fails with an error that
   could pass. By reading, nobody tries the step again, and 4 and 5 are lost, also with drain-then-stop. It stays so: a
   failure ends the work in every stop (G4). The documentation of `drain_then_stop` says it.
7. *The names.* `ChangeStop`, `change_stop`, and in data `drainThenStop` and `stopAtOnce`, so that the call and the data
   have one name. The owner's own word is "stop": it is on the list for his review of the page.
