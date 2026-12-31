# Stage 6, step 12: a change while data flows (UF1 to UF5) - draft

## What this step is

Example: `orders` -> `big-orders` -> `email`, with the store `disk`. A host gives `big-orders` a new setting
while orders come in. The rules UF1 to UF5 say what happens to the data.

- **Today.** A best-effort change under flow works through the public API, and some tests touch it. Most have
  three components, push only before and after the change, and compare no epoch. No host can send an
  all-or-nothing change, so no switch back can be reached.
- **The design.** `lib/spec/unit_flow.qnt` joins a change of the host (`unit_change.qnt`) with the flow
  (`mcg.qnt`). Its action `follow` gives each change of a state to the flow; `begin` and `dataStep` move data.
  - UF1: the flow follows the states; the `stop` of a switch drains first.
  - UF2: a new object that keeps the data goes on; any other begins again, and its readers restart. A switch
    back follows the same answer.
  - UF3: a staged object reads and sends nothing. UF4: an update on the same object leaves the flow alone.
  - UF5: a reader in error at a change fails, as in G9. A new object that keeps the data keeps the error.
- **This step makes** tests only, in two groups. Group A needs best effort and can be written now. Group B
  needs an all-or-nothing change (steps 8, 9a, 9b, 10) or the `lib/` half of step 6c. Step 14: the texts.

## What is there

Read in the frozen tree `trees/m65-try`; nothing was run. Read `unit_flow.qnt` there: the copy in the main
tree is older and has no G10.

- The switch: `lib/src/graph/engine/controller/switch.rs`. `advance_build` builds the new object beside the
  old one, `advance_exchange` publishes Stopping and stops with `StopMode::Drain`, `complete_exchange`
  exchanges.
- The answer reaches the runner in `Wired::built(keeps_data)` (`controller/data_flow.rs`). With `false` the
  runner empties the component and gives its outputs a new epoch.
- Tests that already say a part. Do not write these again (`lib/tests/management/`):
  - `running_changes.rs`: `g6_uf4_a_live_setting_reaches_the_object_that_runs`,
    `g6_a_new_object_goes_on_with_the_data`, `g6_s1_a_component_that_loses_its_data_begins_again`,
    `uf5_g9_a_reader_that_loses_its_place_during_a_change_is_failed`.
  - `active_and_staged.rs`: the `u6_` tests (order of the hooks, a failed build, a retry, a newer definition).
  - `drasilib_unit.rs`: `g6_replace_gives_a_new_object_that_goes_on`,
    `b7_begin_again_empties_the_component_and_its_readers`,
    `g9_replace_keeps_the_error_of_a_lost_place_and_begin_again_ends_it`.
  - `flow_at_a_component.rs`: `f2_a_drain_processes_what_waited_and_nothing_after_it`, and the `g10_` tests.
  - Below DrasiLib, `graph-runner/tests/runner/changes.rs` has the switch and the switch back for both
    answers.
- The kit (`components/scripted/`): `keptSetting` needs a new object and keeps the data, `setting` needs one
  and loses it, `liveSetting` is taken by the running object. `Script::hold(Hook::..)` and `hold_step` stop at
  a gate. `Call::object` says which object did a step. `Keep::Count` sends a count, `Keep::Last` has starting
  data.
- Helpers: `lib/tests/management/new_data_path.rs` (`push`, `settle`, `ids`, `in_time`). The epoch and number
  of a record are read as `numbers` in `stories/host.rs` does; that module is private to the stories.

Four facts that a test must respect:
- `DrasiLib::idle` returns only when the graph is settled. While a hook is held use `wait_records`; after the
  release use `settled(revision)` and then `idle()`.
- The drain and the hooks around it have a limit of 5 s (`DEFAULT_CLEANUP_TIMEOUT`). Release a gate well
  before.
- After a switch of a source, await `Script::wait_run` before the next push, or the push can go to outputs of
  the old object and is refused (`PushError::NotRunning`).
- With a fixed `with_graph_clock` the epochs are exact: an output begins with twice the time in milliseconds,
  and each new beginning adds 2 (`graph-runner/src/world/epochs.rs`). Numbers begin at 1.

## Tasks

1. **One new file**, `lib/tests/management/change_while_data_flows.rs`, with its `mod` line in `main.rs`
   between `apply_definition` and `comes_back`. Public API of drasi-lib and the scripted kit only.
2. **One graph for all tests**, six components with a diamond: `orders` -> `big-orders` and `rush-orders`;
   both -> `all-orders` (one IN port for each) -> `email`; and `audit` on `orders`. The clock is fixed.
3. **Each test pushes before, during and after the change.** "During" is made with gates, never with a sleep.
4. **Each test says all that each reader got**: for `all-orders`, `email` and `audit` the exact list of
   (order, epoch, number) of live records, for each IN port, and the starting data apart. The order between
   the two IN ports of `all-orders` is not asserted.
5. **Each test also says what did not happen**: which components got no hook, and which kept their object.
6. **A test that fails is kept** with `#[ignore = "<the rule and the cause>"]` and reported with what each
   reader got. Nothing in the controller, the runner or the kit is repaired to make it pass.
7. **Group A first.** Group B only when the step that it names is merged.

## Decided for you

- "An accepted update is complete when the exchange is done" (`choices.md`).
- "A component whose set of inputs changes gets a new object and begins again" (`choices.md`).
- At an exchange with another plan the readers "keep their object and restart completely" (`choices.md`).
- "`initialize` is called on a staged object before the switch" (`choices.md`). So UF3 forbids `start`, `run`,
  a step and a question for starting data before the switch, and not `initialize`.
- The words `replace` and `begin_again` "stay refused inside an all-or-nothing change" (`choices.md`).
- The answer about the data holds for the put-back too (unit rule 61; register, line 96).
- A reader in error stays Failed until a start request or a new beginning (G9, UF5; register, line 100).

## Not in this step

Any code outside the test file. A logged graph (stage 7). The hooks and states of an all-or-nothing change
(`u5_` and `u6_` tests of steps 8 to 10). The user's switch and a change of a buffer. Any change of a model.

## Tests

**Group A: a best-effort change, reachable today.** "Pass" is expected from reading; nothing was run.
- `uf1_a_switch_drains_first`: a step of `big-orders` is held at order 2 with 3 and 4 waiting; `keptSetting`
  changes; at Stopping, 5 and 6 are pushed. The old object does 2 to 4, the new one 5 and 6, and `email`
  misses nothing. UF1, G4; `stopReturnsOnlyAfterTheDrain`, `noDrainIsStuck`. Pass.
- `uf1_s1_readers_wait_during_a_switch`: `stop` of `big-orders` is held. `all-orders` and `email` stay Running
  with no hook, and wait: they also get no new order through `rush-orders` (S1, S2). `audit` gets all. After
  the release both paths follow, with no gap. UF1, P4; witness `noReaderWaitsDuringAChange`. Pass.
- `uf2_a_component_that_keeps_its_data_goes_on`: orders during the build, during `stop` and after `start`.
  Each reader has one epoch and no gap; the count goes on. `aComponentThatKeepsItsDataGoesOn`. Pass.
- `uf2_b7_a_component_that_loses_its_data_begins_again`: `setting` changes, `big-orders` has `bootstrap:
  none`, order 4 comes while `stop` is held. The new object does not get 4 and counts from 1. `all-orders`
  restarts on its own object, epoch + 2 and numbers from 1 at `email`; as it waited (S1) and has `bootstrap:
  none` too, it also misses 4 from `rush-orders`. `rush-orders` and `audit` go on with one epoch.
  `aNewObjectBeginsAgain`, `onlyANewObjectBeginsAgain`; B6, B7, A6. Pass.
- `uf2_b1_what_came_during_the_switch_is_starting_data`: the same with starting data from `orders`
  (`Keep::Last`). Order 4 is in the starting data of the new object, and `big-orders` sends no live record of
  it (a load sends nothing). B1, B2. Pass; sort the starting data before comparing.
- `uf2_a_source_that_keeps_its_data_goes_on` and `uf2_b7_a_source_that_loses_its_data_begins_again`: `orders`
  is switched. First: nobody restarts, one epoch. Second: all five others restart on their own objects. For
  `all-orders` assert a higher epoch, not + 2 (open point 3). Pass.
- `uf2_b7_a_component_that_keeps_its_data_restarts_behind_its_sender`: one definition changes `setting` of
  `orders` and `keptSetting` of `big-orders`; `big-orders` begins again for its sender. Witness
  `noComponentThatKeepsItsDataRestartsBehindItsSender`. Pass; the least sure of the group.
- `uf3_a_staged_object_gets_no_record`: `initialize` of the new object is held while orders flow, for
  `big-orders` and for `orders`. The new object has no `start`, `run`, step or question for starting data
  before the switch. UF3; `aComponentWithoutAnObjectHoldsNoPlace`. Pass.
- `uf3_a_staged_object_that_cannot_be_built_changes_no_record`: the build fails for good while orders flow;
  the old object goes on, one epoch, no gap at any reader. UF3, unit rule 50. Pass.
- `uf4_an_update_on_the_same_object_keeps_the_flow`: `liveSetting` of `all-orders` changes between orders. Its
  only hook is `settings_changed`; epochs and numbers go on at `email`. New beside the test of today: a
  component in the middle, and the epochs. UF4; witness `noUpdateOnTheSameObjectKeepsTheFlow`. Pass.
- `uf5_a_place_lost_during_a_switch_fails_only_that_reader`: buffer of 2 at `orders`; `big-orders` loses its
  place while stopped for `keptSetting`. It is Failed (`TooSlow`); `all-orders` and `email` stay Running and
  wait (S1), `audit` gets all; a start request ends the error and `all-orders` restarts. UF5, G9;
  `aComponentThatFailedForItsErrorStaysFailed`. Pass. Await `rush-orders` and `audit` at each push.
- `uf5_a_new_beginning_ends_the_error`: the same with `setting`. No component is Failed; `big-orders` begins
  again. UF5: "The error ends when the component begins again with a new object". Pass.

**Group B1: needs an all-or-nothing change (steps 8, 9a, 9b and 10).** The put-back is made by a new object of
`rush-orders` that fails at `start` after `big-orders` was switched.
- `uf2_a_switch_back_goes_on_where_the_new_object_stopped`: kept data; the count and the epoch go on through
  both switches. `aComponentThatKeepsItsDataGoesOn`; witness `noComponentKeepsItsDataAtASwitchBack`.
- `uf2_a_switch_back_after_lost_data_begins_again`: two new epochs, a count from 1 twice, the old object back.
  Witnesses `noWorkIsDoneAfterASwitchBack`, `noComponentBeginsAgainTwiceForOneChange`.
- `uf3_an_open_change_that_is_prepared_touches_no_record`: one new object is held in `initialize`; orders
  flow with one epoch; then `withdraw`, and again with the time limit. `everyChangeEnds`.
- `uf3_g10_a_sender_with_only_a_staged_object_is_waited_for`: the change adds a source and a reader of it. The
  reader takes no place before the source has its object. `aPlaceIsTakenOnlyWhenEachSenderHasAnObject`.
- `uf5_a_place_lost_during_a_switch_puts_the_change_back`: the reason names `big-orders`; what else holds is
  open point 4. Witness `noPutBackForAFailure`; instance `unit_flow_reader_keeps`.

**Group B2: needs the `lib/` half of step 6c.** Its own `u6_` tests say the hooks; this one says the records.
- `uf2_a_component_with_another_input_begins_again_under_flow`: `big-orders` gets a second input while orders
  flow. The old object works until the switch; then as `uf2_b7_a_component_that_loses_its_data_begins_again`.

## Open points for main

1. **One step or two.** `plan.md` says "Needs step 10". By reading, group A needs nothing that is open. (a)
   Split: A now, B1 after step 10, B2 after 6c. (b) All of it after step 10.
2. **Is the lost order 4 the wanted price?** With `bootstrap: none`, an order pushed while a losing switch
   stops `big-orders` never reaches it, nor `all-orders` through `rush-orders`, which did not change. The
   model allows it (a new beginning takes its place at the end). I found no page that names this price of a
   change. (a) Test it as right. (b) Ask the owner first.
3. **How often a reader of two senders restarts** when both begin again: once or twice. I found no rule that
   says it. (a) Assert only "higher". (b) Fix a number, model first.
4. **UF5 with a put-back.** In `unit_flow_reader_keeps` the component can still be Failed after the put-back,
   and the register says so in its notes on line 100. The survey's test says only "puts the change back". (a)
   The test asserts Failed and a start request. (b) It asserts the put-back only.
5. **The models are smaller than the tests.** No instance of `unit_flow.qnt` has more than three components, a
   diamond, or a start request. What the tests say of those follows the rules in words. Is that enough?
6. **Repairs.** The survey plans "the repairs they ask for"; the task for this draft says none. I wrote none.
7. **The helper for epochs.** (a) A copy in the new file. (b) Move `numbers` from `stories/host.rs` to
   `tests/support/`, which changes a second file.
8. **Where the survey (`surveys/stage-6.md`, 2.4) and today's code disagree.** It says there is no staged
   object, that the old one is disposed before the new one is built, that no test says UF5, and that the
   runner has no exchange with other inputs. None of it is true now. The model's witness names begin small.
9. **Old sentences for step 14**: the header of `unit_flow.qnt` ("no code follows `mcg.qnt` yet"), and
   `lib/AGENTS.md` on which models no code follows.
