# The replay of the unit model, part 2: the engineer's report (2026-12-31)

Brief: `lib/spec/overhaul/briefs/stage-6-replay-2.md`. The files: `lib/tests/management/unit_replay.rs`,
`lib/tests/management/unit_replay/`, `lib/tests/management/unit_runs/`. The replay itself passes. It reports
ten new differences between `drasilib_unit.qnt` and DrasiLib, each with an ignored test that fails for its
reason. Nothing was repaired. The judgements below are the engineer's, not the owner's.

## Runs that are kept (steps compared of all steps)

| Instance | Seed | Runs | Compared |
|---|---|---|---|
| `best_effort` | 0x100 | 33 | 334 of 804 |
| `memory` | 0x10000 | 21 | 273 of 358 |
| `all_or_nothing` | 0x10000 | 28 | 340 of 469 |
| `wait` | 0x10000 | 33 | 437 of 861 |

`SEEDS` in `unit_runs/make_runs.py` holds a seed for each instance, because no one seed had every row.

## The ten new differences

Each line: the kept run and step; what the model does against what DrasiLib does; the action of the model;
the judgement; the ignored test.

1. `best_effort` 7/7. A start after a failed update: refused, against done or the failure of the update.
   `requestStart`. The code is wrong. `u4_a_start_after_a_failed_update_is_refused`.
2. `best_effort` 12/6. A stop request for a Failed component whose new object could not be built: the
   model builds and switches, DrasiLib keeps the old object with the update pending. `requestStop`. The
   code is wrong by this model; `unit_change.qnt` was not compared.
   `u4_a_stop_of_a_failed_component_builds_its_settings_again`.
3. `best_effort` 10/2 and 2/4, `memory` 12/2. A stop of the instance during a start or a retry of a failed
   creation: the model is settled, `settled` of DrasiLib gives "startup superseded by stop", and in some
   runs the creation is not tried again either. `start`, `requestRetry`, `stop`. The code is wrong.
   `u1_a_stop_during_a_start_leaves_no_error`.
4. `best_effort` 11/8. A stop of the instance during an update in place: the change is applied, against
   the same error. `stop`, `update`. The code is wrong. The same error came as a race (87 of 1,500
   repeats of one run under load) when a stop met the last starts of a change; the driver of the replay
   now waits for `applied_revision` there, so no kept run shows the race.
   `u1_a_change_that_a_stop_of_the_instance_interrupts_is_applied`.
5. `best_effort` 13/13. A stop of the instance while a running component leaves: done, against `stop()`
   fails with "obsolete component generation". `stop`. The code is wrong.
   `u1_a_stop_of_the_instance_during_a_removal_succeeds`.
6. `memory` 9/2. A shutdown with a removal that has not ended or has failed: the model erases nothing,
   DrasiLib tells the component to erase. `shutdown`. **Two models differ**: `component_state.qnt` keeps
   the removal at a shutdown. This needs the owner. `u1_a_shutdown_erases_nothing`.
7. `wait` 4/7. A part leaves a component whose creation failed: it stays CreationFailed, against Pending
   with "part absent" and the failure gone. `partLeaves`. The code is wrong (rule W2 of
   `dependency_wait.qnt` agrees with the unit model). `u4_a_failed_creation_stays_when_its_part_leaves`.
8. `wait` 21/10. A part leaves a component whose removal failed: disposed and gone, against Disposing
   with "clean-up failed". `partLeaves`, `remove`. **Two models differ** (W2 allows DrasiLib's state).
   This needs the owner. `u4_a_removal_that_failed_ends_when_its_part_leaves`.
9. `wait` 2/15. An all-or-nothing change of a component that is not built and lacks its part: it stays
   open and Changing, against applied and Settled. `beginApply`, unit rules 33 and 59. The code is wrong.
   `u5_a_change_of_a_component_without_its_part_stays_open`.
10. `wait` 13/4. A start of the instance while the open change removes a component whose creation failed:
    it stays so, against built and Running. `start`. The code is wrong.
    `u5_a_start_leaves_what_the_open_change_removes`.

The eight ignored tests of part 1 all still fail. One earlier test is not ignored any more and passes:
`u1_a_retry_starts_nothing_…`. New and passing: `u5_u6_runs_of_wait`.

## Steps of the model that the replay leaves out (kept runs)

`AnEndOfAChangeThatNoGateHolds` 4, `AFailureThatNoGateHolds` 1,
`APutBackBeforeTheSwitchOfAFailedComponent` 3, `ABuildBeforeAStartOfTheInstanceIsDone` 1,
`AShutdownBeforeTheInstanceIsBuilt` 3, `AFailureOfACallThatAPutBackMeets` 1,
`AStepBetweenTwoBuildsOrUpdates` 1, `AStepWhileAStopWaitsForARemoval` 1, `ANoToTheQuestion` 2,
`ARemovalWithoutAnObjectThatFails` 3, `AFailureOfAComponentWhoseRemovalFailed` 1,
`AMoveOfThePartWhileAChangeIsOpen` 5 (a question for the owner), `AStartAfterAFailedCreation` 1 and
`ARequestThatIsAsItIsAlready` 1. The last two are decided since (decision 107): take them into the replay
when the models hold that decision.

Rows that differ and were known before: `AStopOfTheInstanceWithAFailedComponent` 14,
`…WithAnUpdateNotBuilt` 1, `ARetryAfterAFailedUpdate` 1, `APutBackAfterAFailedUpdate` 1,
`APutBackAfterAFailedCreation` 1, `AStartWithAFailedCreationWhereAnotherFails` 3 (widened: the other
component may have failed earlier with an update or a removal), `AnAdditionAfterTheStopOfAnEmptyInstance` 3,
`AChangeBackToTheSettingsOfAFailedObject` 1.

## The gates of the replay

Made: a failure, a stop, a shutdown, a withdrawal or the time limit between the calls of the components,
and a put-back before the next call of the other component. Not made: the first eight rows of the list
above (no hook is left to hold; a failure during a call on the same component; the exchange of a component
at rest; builds and updates that DrasiLib makes one by one in its own order). Nothing tells that a stop or
a shutdown has begun: there the order is only "asked before the held calls went on". The answer of a start
or of a request that a stop interrupts is not compared.

## Its runs, in its own copy (on the code of merge 82)

Two campaigns pass with the final rows: seed 0x100, 3,696 runs and 53,045 steps compared; seed 0x200,
3,694 runs and 53,001 steps. `drasi-lib`: 1494 tests passed, 26 skipped. Clippy and fmt clean.
`conformance.py`: 53365 state changes, 0 not allowed.

## Not confirmed

- The limit is 4 seconds of real time for a change that ends by its time limit: a machine that stalls
  that long gives a false failure. A fully paused clock could not be used: in about 3 of 100 repeats it
  ran ahead while DrasiLib worked.
- `lib/spec/README.md` said that no test replays a run of a model; the primary corrects that line.
