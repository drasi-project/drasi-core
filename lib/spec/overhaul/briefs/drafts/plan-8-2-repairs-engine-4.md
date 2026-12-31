# Plan 8.2, repairs in the engine, step 4: the instance beside a failed component

Short: `ctl/` = `lib/src/graph/engine/controller/`, `rt.rs` = `lib/src/graph/runtime.rs`, "the unit model" =
`lib/spec/drasilib_unit.qnt`, "the replay" = `lib/tests/management/unit_replay.rs`.

## What this step is
Example: an instance with the source `orders` and the reaction `email` (component 0 and 1 of the unit model).

**Today.** `email` is Failed, or runs with its old object because its new one could not be built. The host
stops the instance: the error of `email` is gone (D1), or its old object is disposed and the new one is built
(D2). The host starts the instance and `orders` fails: the failed creation of `email` is not tried again (D5).
The host stops an instance without components and adds `email`: it starts (D6). An all-or-nothing change of an
`email` that had refused an update is put back: `email` stays Failed with its old object (D8). And five places
of the engine can, by reading, make an `email` at rest Failed for a cause that rule P3 does not have.
**The design** (read these first):
- Unit rules 3, 4, 17, 20, 54, 55, 60 (`lib/spec/rules/drasilib-as-a-unit.md`); P3, P8, P9, P12 and G9
  (`computation-graph.md`, same folder); register line 106 (`decisions.md`).
- `stop` of the unit model: only a Running component becomes Stopped; every other node stays as it is, with
  its failure, its objects, `stale` (the update that could not be built) and `toRun` (`aStopKeepsTheObjects`).
- `start`: a CreationFailed component that the program did not supply and that does not leave becomes Pending,
  whatever another component does. `toRun` comes from the definition (`aStartStartsWhatIsToRun`).
- `wantsRun`: the instance runs and the component is to run (`runsOnlyInARunningInstance`). `putBack`: a
  component with `failure == Update` gets `Recreate`, with the settings from before the change.
- `component_state.qnt`: `TRANSITIONS` has Stopped and Blocked to Failed, and `onlyAChangeOfAHostFailsAtRest`.
**This step**, in two parts by one engineer after the other, 2 to 4 hours each. Both change `ctl/switch.rs`.
- **4a, the instance**: tasks 1 to 4. Files: `rt.rs`, `lib/src/lib_core.rs`,
  `ctl/{drain,stop,states,handle_requests,event_loop,switch}.rs`, `lifecycle.rs` for open point 2.
- **4b, the put-back and the guard**: tasks 5 to 8. Files: `ctl/{open_change,switch,completion,start,shutdown,
  observations}.rs`, `operations.rs` for open point 4, `lib/src/graph/inspection.rs`,
  `lib/src/graph/component/lifecycle/model.rs`.
Both correct `lib/AGENTS.md`. **The next step**: <main: what follows; D4 and D7 are in `lib/src/management/`>.

## What is there
Read in `m85-try`; nothing was run. Step 3 changes some of these files: find the functions by name.
- **D1.** `Runtime::stop_all` (`rt.rs`) sends `Command::StopMembers`; `handle_command` (`ctl/event_loop.rs`)
  calls `instance_stops` and submits `HandleRequest::StopMembers`. From there it is the way of a stop of one
  component, `DrainReply::Stop`: `begin_drain` (`ctl/drain.rs`), then `begin_stop_reply` (`ctl/stop.rs`). For
  a Failed `email` no hook is due, so `acknowledge_stop` ends the failure (`acknowledge_stopped`,
  `cleared_by_stop` in `lifecycle.rs`). That is `requestStop`, not `stop`. `begin_stop_reply` also forgets a
  failure from before the request while `email` is still Stopping (`failure_stop`, `failed_before_stop`).
- **D2.** `begin_drain` calls `builds_again_after_a_stop` (`ctl/switch.rs`) for every `DrainReply::Stop`. For
  a component that is started it turns `Build::Failed` into `Build::Due`. Its comment names `requestStop`.
- **D5.** `DrasiLib::start_accepted` (`lib_core.rs`) returns when `start_parallel_components` fails, before
  `reconcile_for_startup`. But `Runtime::start_graph_components` leaves the retry of a creation that can pass,
  and a new object for a damaged one, to that reconciliation (`request_retry`, then `continue`).
  `start_pruning` is skipped too.
- **D6.** `stop_all` sends nothing when there are no members, so `instance_stops` (`ctl/to_run.rs`) is not
  called and `Graph::instance_runs` stays true. By reading, a request with no member is answered at once.
- **D8.** `Operations::plans_the_way_back` (`ctl/open_change.rs`) puts a changed component with an object that
  neither was switched nor took its settings in place into `stay`. An `email` that had refused an update
  before the change (`ObservedComponent::update_failed`) is among them.
- **D8, a second form**, by reading only: `email` has object 1 and refused the settings 2. A change to 3 has
  switched it, and `orders` fails. `is_exchanged_in_the_change` keeps object 1, and `complete_exchange`
  (`ctl/switch.rs`) brings it back Stopped, with no failure, and starts it as if it had the settings 2.
- **Failed at rest.** `publish_failed_at_rest` (`ctl/completion.rs`) has two callers: `fail_operation` (an
  `Operation::Reconfigure` at rest) and `complete_exchange` (a damaged object that comes back).
- `update` (`ctl/observations.rs`) calls `GraphInspector::publish` (`inspection.rs`), which gives the old and
  the new state to `record_published` (`lifecycle/model.rs`) in builds with `test` or `test-support`; the
  tests of `lib/tests/` have the second. `GraphRun::poll` (`engine/run.rs`) catches a panic of the controller,
  so a panic in `publish` does not fail a test by itself.
**The five places.** "No": by reading, no sequence of public calls reaches it from rest.
- (b1) `fail_operation`, the `Operation::Stop` of an exchange at rest (`advance_exchange`). No: no `stop` hook
  is due; only `wired`, `recover`, the time limit or a launch can fail. The model: `switch` is one step with
  no hook and cannot fail. Repair: open point 3.
- (b2) `fail_operation`, an `Operation::Start` that cannot be launched (`decide_start_members`). No: what can
  fail there are internal errors. The model: Starting, Stopping, Failed. Task 6.
- (c) `complete`, the branch of `stop_after_abort` with `slot.damage()`. No: a stop waits for a `Reconfigure`
  (`HandleRequest::ready`), and an aborted `Create` is not at rest. It would be cause 1 of P3. Task 6.
- (d) `complete`, a `Stop` that returned with `late_failure`. No: that needs an object that a cut stop left
  with the runner, and that one is Stopping. No model has it. Task 6.
- (e) `complete_retirement` (`ctl/operations.rs`). Yes, with a destructor that panics. Open point 4.
- (f) `cleanup` (`ctl/shutdown.rs`), two places. Yes. Cause 1 of P3. Task 7. `email` is Stopped. The host
  changes a setting that its object can take, and the hook `settings_changed` is held. `shutdown()` waits for
  it (`HandleRequest::ready`) until its limit, then `cleanup` cancels it. The launch answers
  `interrupted("reconfiguration cancellation")`, which damages the object.

## Tasks
### Part 4a
1. **A stop of the instance ends no error** (D1; `stop`). After it `email` is Failed with the same failure,
   and it is to run as before. A failure from before the stop, whose `stop` hook still runs, ends Failed as
   well. The answer of `core.stop()` does not name such a failure as one of the stop. A stop request for
   `email` alone ends the error, as today (`requestStop`). What a start of the instance and an own retry of
   the graph then do: open points 1 and 2. Contended with step 3: `handle_requests`, `event_loop`.
2. **A stop of the instance builds nothing** (D2; `aStopKeepsTheObjects`). `email` is Stopped with its old
   object and `Problem::UpdateNotBuilt`, and the next start starts that object. Only a stop request for
   `email` alone builds again. Contended: none.
3. **The graph is told of every stop of the instance** (D6; `runsOnlyInARunningInstance`), also with no
   component. What a later change adds stays Stopped until the next start. Contended: `rt.rs`.
4. **A start does all of its work, whatever fails** (D5; `start`). When the start of `orders` fails, the
   failed creation of `email` is still tried again, a damaged object still gets its successor, and the pruning
   begins. Then the start answers `PartialStart` with every component that is failed at that moment, each
   named once (unit rule 4); an `email` that is built now is not named. A deadline that passed, a cancellation
   and a graph that is gone end the start at once, as today. Contended: `lib_core.rs`.
### Part 4b
5. **A put-back builds a component anew that had refused its update** (D8; `putBack`). Such an `email` gets a
   new object with the settings from before the change, keeps its data, and starts if it is to run and the
   instance runs. The object that refused is never started again. This holds before the apply, after it, and
   in the second form. The two models agree: `putBack` of `unit_change.qnt` gives `v.kind`, and `needsNew`
   makes a new object for a Failed component; in the second form neither keeps the object (`canDiscard`,
   `kept`: it has not the settings from before). Contended: `open_change.rs`.
6. **The places that no host reaches.** (b2): the component passes through Starting and Stopping, as
   `complete_exchange` does for `not_placed`. (c): at rest, the damage of a cut `Reconfigure` comes through
   `publish_failed_at_rest`. (d): nothing changes. Contended: none.
7. **A setting that the shutdown cuts at rest** (f). Both places come through `publish_failed_at_rest` for a
   component that is Stopped or Blocked, so a Blocked one waits for nothing any more in the same publication.
   Contended: none.
8. **The guard** (P3). In every build with `test` or `test-support`, a publication that takes a component from
   Stopped or Blocked to Failed and does not come from `publish_failed_at_rest` makes the test that runs it
   fail, also when that test looks at nothing, and names the component. It sits in `GraphInspector::publish`,
   beside `record_published`, which has both states. `publish_failed_at_rest` names its component there, for
   one publication. A panic alone is not enough: choose a way that a caught panic cannot hide, and report it.
   `publish_state` (tests only) goes from rest straight to Failed: it does the same. Contended: none.
**`lib/AGENTS.md`**, in the same change. 4a: "only `retry_component`, a stop of the running component or a
newer definition builds again" and "a stop request, and a retry [...] only acknowledges the failure" (not a
stop of the instance); "unless a stop was requested since" (for that component); "Instance startup
(`DrasiLib::start`) reports ..." and "Bulk startup reports ..." (the reconciliation follows also after a
failure of the sweep). 4b: "a put-back switches back to it without a build ..." and "`publish_failed_at_rest`
[...] is the one function ..." (name the guard).

## Decided for you
- "D8 is in `controller/open_change.rs`"; D1, D2, D5, D6 "are repairs of the start and the stop of the
  instance" (`plan.md`, stage 6, item 14, "14c").
- "A start of the instance sets "to run" from the definition [...] and a stop of the instance leaves it"
  (`choices.md`, "The repairs in the engine (plan 8.2)", pick 2).
- "the next step in `controller/completion.rs` adds a check in the code under test that every change from
  Stopped or Blocked to Failed comes through the one function, and judges each of the five on the model"
  (`choices.md`, "Failed at rest in the code", pick 1).
- The two causes and no third: register line 106. A new cause would be a change of the rule.

## Not in this step
- D3 (closed), D4 and D10 (called D7 in `plan.md`): `lib/src/management/`. D9, a creation that had failed
  before the change: the two models differ, for the owner.
- `lib/src/management/`, the replay and `unit_runs/` (`main` takes each `#[ignore]` and each row of `DIFFERS`
  away), `graph-runner/`, `graph-flow/`, `ctl/data_flow.rs`, `ctl/data_flow/logged.rs`, `ctl/deploy.rs`, every
  model and every rules page.

## Tests
Fixtures. Engine: `Shop` in `ctl/tests/open_change.rs` (its component is `big-orders`; `opens`, `applied`,
`puts_back`, `gets_a_live_setting`, `states_from`), and `lib/src/test_fixtures/scripted.rs` (`graph_source`,
`graph_reaction`, `graph_edge`). Public: `Scripts` with `builder`, `started`, `settle`, `state`,
`starts_without` (`lib/tests/support/scripted_instance.rs`) and a definition with `orders` and `email` only.
"P": a permanent error, so that no retry of the graph comes between.
4a, public, in `lib/tests/management/to_run.rs`:
- `u1_a_stop_of_the_instance_leaves_a_failed_component_failed`: `email.fail_step(1, ..)` (P), `core.stop()`;
  Failed, the same cause in `needs_fixing()`.
- `u1_a_stop_during_a_failure_leaves_it_on_record`: `email.hold(Hook::Stop)` after the failed step (P),
  `core.stop()`, release; Failed. `stop`.
- `p9_a_stop_of_one_component_still_ends_its_error`: the same with `stop_component("email")`; Stopped, no
  finding. `requestStop`.
- `u1_a_stop_of_the_instance_keeps_an_update_that_was_not_built`: `email.fail_next(Hook::Initialize, ..)` (P),
  a change, `core.stop()`, `core.start()`; one object works before and after, `UpdateNotBuilt` stays.
  `aStopKeepsTheObjects`.
- `u1_what_is_added_after_the_stop_of_an_empty_instance_does_not_start`: start and stop with no component, add
  `email`; Stopped, no `start` hook; the next start runs it. `runsOnlyInARunningInstance`.
- `u1_a_start_that_fails_still_tries_a_failed_creation_again`: `retryLimit: 0`,
  `email.fail_next(Hook::Initialize, Error::retryable(..))` and `orders.fail_next(Hook::Start, ..)` (P);
  `starts_without(&core, &["orders"])`, and `email` has a second object. Second case: `email` fails again,
  both are named. `start`, unit rule 4.
4a, engine, a new file `ctl/tests/instance_stop.rs`:
- `u1_a_stop_of_no_member_stops_the_instance`: `stop_members` with an empty map; then a component is added
  that is to run, and it stays Stopped. D5 has no engine test: its cause is in `lib_core.rs`.
- `u1_the_two_stops_end_a_failure_differently`: `stop_members` leaves Failed, a stop by the handle ends it.
4b, engine, in `ctl/tests/open_change.rs`, with `Shop`:
- `u5_a_put_back_replaces_an_object_that_refused_its_update`: `fail_next(Hook::SettingsChanged, ..)` with
  `gets_a_live_setting`, `opens(new_settings)`, `puts_back`; a new object with the live setting runs, and the
  old one gets no `start`. `putBack`. Second case: one that is not to run stays Stopped.
- `u5_a_refused_object_does_not_come_back_from_a_switch`: the same with `applied` (the second form). `kept`.
- `p3_a_setting_that_the_shutdown_cuts_fails_at_rest_directly`: `hold(Hook::SettingsChanged)` on a Stopped and
  on a Blocked component, the clean-up of the graph; the published states are rest, Failed, and then those of
  its `dispose`.
- `p3_the_guard_refuses_another_way_to_failed_at_rest`: a publication by hand from Stopped to Failed is
  caught, one through `publish_failed_at_rest` is not. It must fail without the guard.
4b, public, in `lib/tests/management/unit_change.rs`:
- `u5_a_withdrawal_replaces_an_object_that_refused_its_update`: `email` refuses a best-effort change; an
  all-or-nothing change of `email` waits for the absent `vault`; `withdraw`; `email` runs with a new object
  and the settings that it had refused. `putBackRestoresTheConfiguration`.
These tests of today must pass unchanged: `u1_a_failure_ends_in_a_stopped_instance_and_nothing_starts`
(`until_its_way_out.rs`), `u6_a_stop_of_a_component_that_runs_builds_the_new_object_again`
(`active_and_staged.rs`), `u6_an_object_that_had_failed_comes_back_without_its_failure`,
`u6_a_damaged_object_comes_back_failed` (`ctl/tests/open_change.rs`).

## Open points for main
1. **A start of the instance with a Failed `email`.** D1 hides it today: the stop ends the error first.
   `start` of the unit model leaves Failed as it is. `start_graph_components` starts it, by its comment for
   G9, and replaces a damaged object. G9 speaks of "a start request of the user". `choices.md` (the replay,
   pick 3) only names the difference. Choices: (a) follow the model: it stays Failed and the start names it;
   then `p3_a_start_of_the_instance_builds_a_new_object_after_damage` (`failures_and_ends.rs`) and
   `early_query_activation_failure_is_visible_and_bulk_stop_allows_another_attempt`
   (`lib/src/graph/runtime/tests.rs`) change, and the damaged part of task 4 goes; (b) leave the code, as a
   difference for the owner. After D1 the replay will meet it.
2. **The graph's own retry in a stopped instance.** `retries_by_itself` and `own_retry_due` (`lifecycle.rs`)
   ask `to_run` and not if the instance runs. So after D1 an `email` whose failure can pass keeps the graph
   Changing, and the retry of the driver ends its error and starts nothing. The unit model has no own retries,
   but `wantsRun` lets nothing start; `component_state.qnt` has no instance. Choices: (a) no own retry of a
   Failed component while the instance does not run (the published graph must then say that it does not run);
   (b) leave it, and D1 holds only for failures that cannot pass. If (a), does the retry go on after the next
   start?
3. **(b1), an exchange at rest that fails before the exchange.** The model has no such step. Choices: (a) at
   rest with the old object and a problem as after a failed build (unit rule 50, `UpdateNotBuilt`); (b) as
   today, Failed, which the guard refuses; (c) an internal error of the graph.
4. **(e), a destructor that panics.** `email` is Stopped and gets new settings in a change that also drops a
   resource or a component type; its destructor panics. `retire!` in `ctl/reconcile/commit.rs` damages every
   component of the change, and `complete_retirement` publishes Failed from Stopped. By reading. No model has
   it. Choices: (a) it stays at rest and the error is only logged, and its slot is not damaged
   (`ctl/reconcile/`); (b) Starting and Stopping, which never took place; (c) the owner adds a cause.
5. **The second form of D8 with an update that was not built.** `email` has object 1 and `UpdateNotBuilt` for
   the settings 2; a change to 3 switches it and is put back. The models do not keep object 1 there either
   (`staged` is not the settings from before). The code keeps it on purpose: it comes back with the settings
   1, and the earlier update is owed again (`had` and `earlier` of `OpenChange`). Is that a difference to
   list?
6. **Unit rule 55** says of a component that was already Failed: "it stays Failed". `putBack` builds it anew
   after a refused update. Task 5 follows the model; the page has no sentence for it.
7. **`requestStop` for a Failed component** also clears `stale` in the model; `builds_again_after_a_stop` asks
   `is_started`. No row of the replay names it. Repair it here or list it?
8. **The rest.** `start_accepted` is in `lib_core.rs`, not in `rt.rs` as the task text says.
   `Command::StopForShutdown` shares the request of D1 and stays as it is: `shutdown` of the model leaves no
   failure. The replay, part 2, is in work in the copy `wl`: <main: its new rows on the start or the stop of
   the instance>.
