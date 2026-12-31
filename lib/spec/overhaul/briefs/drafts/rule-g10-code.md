# The code follows rule G10: when a component takes its place
## What this step is
Running example: the source `orders` sends to `big-orders` and to the reaction `audit`. `audit` starts empty.

**Today.** `audit` is built and started before `orders` has an object. It takes its place at once. Then
`orders` is built. A new object begins its output again, so each reader that has a place loses it and restarts
completely (G6, B7). The first object of `orders` restarts `audit`, and `audit` had nothing to lose.

**The design** (G10, register line 104). A component that does not load from its inputs (B1, B3) takes its
place on them (A9) only when each of its senders has an object NOW. Until then it reads nothing, also from a
sender that runs, and the graph names the sender without an object (G7). A LATER new object of a sender that
lost its data still restarts its readers. The price: a reader of two senders waits until both have an object.

In `lib/spec/graph_flow.qnt`: `withoutAnObject`, `waitsForAnObject`, and the action `beginOrFinishLoad` (part
of `dataStep`). `graph_flow_logged.qnt` has the same action, `unit_flow.qnt` has it as `begin`. Four
invariants: I1 `aPlaceIsTakenOnlyWhenEachSenderHasAnObject`, I2 `theFirstObjectOfASenderRestartsNoReader`, I3
`aWaitForAnObjectHasThatSenderAsItsCause`, I4 `theNoticeGoesOnAlsoDuringAWaitForAnObject`.

**This step makes** the flow core, the runner and DrasiLib's status follow G10. The next steps that meet it
are stage 7, step 13 (a start from the store) and stage 6, step 6 (the switch to a staged object).

## What is there
**Flow core, `graph-flow/src/`**
- `flow.rs`: `Flow::begin` and `Flow::finish_load` give the place. `Flow` alone does not know objects.
- `graph_flow.rs`: `GraphFlow` joins the states and the flow. Its `begin` and `finish_load` check only that
  the flow has followed the states. `Joint::object` is the object that the flow has followed (`g.live`).
- Where the first object restarts a reader: `GraphFlow::follow` finds `ObjectEvent::New`
  (`Joint::object_event`), `Flow::follow` calls `begun_again` of `world.rs`, and `restarted` turns each
  `Place::Placed` into `Place::Lost`. A reader with no place gets nothing. The model's `follow` does the same,
  also after the patch. So this code stays: under G10 no reader has a place at the first object.
- `action.rs`: `Reason` has no reason for a sender without an object.
- Logged graph: `object_event` says `New` only when the component does not keep its data. After
  `GraphFlow::crash` no component has an object; one with a place on `disk` keeps it and never calls `begin`.

**Runner, `graph-runner/src/`**
- `world.rs`: `World::settle` asks `begins` for every component after each change that is not a record.
  `begins` calls `flow.begin(at)?`, so a refusal is an error of the whole call. `begins_to_load` shows how a
  refusal becomes a wait: it answers `Ok(false)` for `Reason::SenderHasNoState`.
- `world/load.rs`: `World::finish_load` is called once, by `Work::load_all` in `work/load.rs`, when all the
  data is read. Nobody asks a second time. `Event::Ready` and `LoadOutcome::Done` are told there.
- `world/idle.rs`: a component in `Doing::Starts` is no work. `gets_starting_data` answers yes for a loaded
  reader whose provider works, so with G10 alone `Runner::idle` would never return for it.
- `world/notices.rs`: the hidden sender of notices gets the object of its component, before the component
  does. It never holds the component, and no host knows it.
- `ComponentFlow` (`World::flow_of`) says what a component does, with no cause of a wait.

**DrasiLib, `lib/src/`**
- `audit` is `Running` during the wait. `component_state.qnt` needs no new state: a component can be Running
  before its producer is built (`witnessNoRunningBeforeItsProducer`), and G2 says the same.
- `lib_core/api/state.rs`, `graph_state`: `needs_fixing` names `orders` and its problem (say
  `CreationFailed`). Nothing says that `audit` waits for `orders`: a Running component has no `waiting_for`,
  `graph()` shows `ConnectionState::Connected`, and the component log says a wait only of a Blocked or unbuilt
  component.
- `lib_core/api.rs`: `info` makes `ComponentInfo` and reads `publication.flow.flow_of(&id)`. `DrasiLib::idle`
  is `Runner::idle` and a settled graph.

`.overhaul/briefs/stage-7-step-9.md` does not let its engineer (`s7-9`) change `graph-flow/` or `lib/`. It is
at work in `graph-runner/src/world.rs`, where part 2 is.

## Tasks
**Part 1: `graph-flow/`.** Files: `src/graph_flow.rs`, `src/action.rs`, `src/lib.rs`, tests.
1. **The guard** (`beginOrFinishLoad`; I1, I2). `GraphFlow::begin`, and `finish_load` of a component that
   loads from a provider, are refused while a sender has no object. The refusal has a `Reason` of its own, and
   `waits_for_the_store` is false for it. `finish_load` of a component that loads from its inputs is not held.
   `open_streams` is not held: a component with a provider loads during the wait. `Flow` does not change.
2. **The question** (`withoutAnObject`, `waitsForAnObject`; I3). A caller can ask `GraphFlow` for which
   senders a component waits. None when it has its place or loads from its inputs. Each sender comes once.
3. **The logged graph** (LG4, `graph_flow_logged.qnt`). The guard and the question are the same code, on
   `Joint::object`. After `crash` a component with no place on `disk` waits until each sender is built again.
4. **The recorded runs.** First repair `tests/runs/make_runs.py`:
   - `seenNow` of the joined models must say `begin` and `finishLoad` only for a component that does not wait.
     Each guard of `LOGGED_GUARDS` must still match once.
   - Three texts put `g' = g` beside `dataStep`: `STEP_LATE`, `STEP_OF["graph_flow"]` and `STEP_WIDE`.
     `dataStep` now sets `g'` itself.
   - The name and the component of a step in `beginOrFinishLoad`: open point 2.
   Then, from the root of `drasi-core` with the new models in `lib/spec`, run this. It uses `quint run`, the
   simulator; TLC is not needed. `mcg` and `lcg` did not change: keep their runs.
   `python3 graph-flow/tests/runs/make_runs.py --model graph_flow --model graph_flow_logged --model unit_flow`
5. **The lists that tests compare with the models.** `replay.rs`: the new examples `graph_flow_empty_readers`,
   `graph_flow_empty_join`, `graph_flow_logged_empty_readers`, `unit_flow_empty_reader`, in the models' order,
   and `Action::Begin` is no longer left out of "every step". `properties.rs`: I1 to I4 and the new witnesses,
   and "busy" is `busyFlow` (a component that waits is not busy), also in `rest` of `random_states.rs`.
   `actions.rs` and the tables of `src/lib.rs`: up to G10. `names_in` must read the nested `dataStep`.
6. **The exception goes.** `random_states.rs` calls no `begin` that G10 holds back. The ignored test
   `one_change_disturbs_only_what_reads_it_also_before_the_first_object` runs and is green. Not as it stands:
   its `begin` calls are refused now, so it would show nothing. After `orders` is built it lets both readers
   begin, and checks that both have their place and neither restarted. `began_before_its_sender` (`watch.rs`,
   `logged_changes.rs`, `properties.rs`) and `Strict` go, so the default check covers this case too.

**Part 2: `graph-runner/`.** Files: `src/world.rs`, `src/world/load.rs`, `src/world/idle.rs`, `src/runner.rs`,
`src/watch.rs`, tests.
7. **A wait is no error** (`beginOrFinishLoad`). A component that starts empty and waits stays in
   `Doing::Starts`, and `settle` goes on with the others. When the last sender gets its object, the component
   takes its place in the same call, and no controller has to ask.
8. **A loaded component waits too.** When the data of a provider is all read and a sender has no object, the
   runner keeps the load as complete and takes the place in a later `settle`. The provider is not asked again,
   and no step runs twice. A stop, a failure or a new object during the wait ends it as it ends a load today.
9. **`Runner::idle` returns during the wait** (`busyFlow`, `atRest`), for both ways to start. A drain ends at
   once (`noDrainIsStuck`, A12). The rustdoc of `Runner::idle` says so.
10. **The cause** (I3). `ComponentFlow` names the senders without an object, by the ids of the controller. The
    hidden sender of notices is never among them.

**Part 3: `lib/`.** Files: `src/lib_core/api.rs`, `src/status.rs`, tests in `tests/management/`.
11. **A host reads the cause** (G7, I3): "`audit` waits for `orders`, which has no object", from the public
    API. `audit` stays Running, is in no `holds_back`, and the entry of `orders` in `needs_fixing` stays as it
    is (`startedHasNoCause`, P13). The answer goes when `orders` is built, without a request.
12. **`DrasiLib::idle()`** returns during the wait; its rustdoc says so.
13. **`lib/AGENTS.md`**, line of `graph_flow.qnt`: it has the sentence of `.overhaul/scratch/mc1/words.md`,
    without "(the code does not follow this yet)".

## Decided for you
- The rule and its price: G10 in `lib/spec/rules/computation-graph.md`, register line 104 (owner, 2026-12-30).
- "A component that has its place on `disk` keeps it. One that has none waits until each of its senders is
  built again (G10)" (LG4). "A sender that has only a staged object has no object yet (G10)" (UF3).
- Choice 35 kept the code as it was "until he answers". He has answered: the marked test becomes ordinary.

## Not in this step
- A change of a model, a property or a rule. If the code cannot follow one, stop and tell main.
- The runner on a logged graph that begins from its store or follows a crash: stage 7, step 13. It must report
  "no object" for each component after a crash; the guard of part 1 then does the rest.
- Note for stage 6, step 6: the runner must not report a staged object as the object of its component. Then a
  sender with only a staged object holds its readers, with no more code (UF3).

## Tests
In `graph-flow/tests/flow/states.rs` (T1 to T6), `logged_states.rs` (T7) and `random_states.rs`:
- T1 `g10_the_first_object_of_a_sender_restarts_no_reader`: the fault. Two readers start empty and run before
  `orders` is built. Then both take their place, epoch and state unchanged, no restart (I2).
- T2 `g10_a_reader_of_two_senders_waits_until_both_have_an_object`: nothing is read from the one that runs.
- T3 `g10_b2_a_reader_that_loads_from_its_inputs_is_not_held`: it waits under B2 as before.
- T4 `g10_b3_a_reader_with_a_provider_loads_and_takes_its_place_later`: refused at the end only (I1).
- T5 `g10_g5_a_reader_keeps_its_place_when_the_object_of_its_sender_goes`; and G6: a later new object of a
  sender that lost its data restarts it.
- T6 `g10_a_sender_that_loses_its_object_first_holds_the_reader_again`: it waits until the next object (I1).
- T7 `g10_lg4_after_a_crash_only_a_reader_without_a_place_waits`: the other goes on from its place.
In `graph-runner/tests/runner/start.rs` (T8, T9) and `idle.rs` (T10):
- T8 `g10_a_reader_that_starts_empty_takes_its_place_when_its_last_sender_is_built`: `Event::Ready` comes
  once, other components go on meanwhile, `flow_of` names the sender and then nobody (I3).
- T9 `g10_b3_a_loaded_reader_waits_and_is_not_loaded_again`: also with a stop during the wait.
- T10 `g10_idle_returns_while_a_reader_waits_for_the_object_of_a_sender`: started empty, and loaded.
In `lib/tests/management/flow_at_a_component.rs` (T11, T12) and `idle.rs` (T13), with scripted components.
`orders` gets no object by `fail_next(Hook::Initialize, Error::permanent(..))`; `retry_component` builds it:
- T11 `g10_g7_a_host_reads_which_sender_a_reader_waits_for`: `audit` Running, the cause is `orders`; after the
  retry the cause is gone, the next order arrives, and `audit` had one `start` (I3).
- T12 `g10_a_reader_of_two_sources_reads_nothing_until_both_are_built` (I1).
- T13 `g10_idle_returns_while_a_reader_waits_for_its_sender`.

Comparison with the models: the recorded runs (task 4) replay G10. `lib/spec/conformance.py` sees nothing of
it: it judges changes of published states only, and this step makes no new change.

## Open points for main
1. **Where a host reads the cause.** I3 asks only that `orders` has a named cause; no source names the place.
   (a) A field of `ComponentInfo`. (b) A new `ConnectionState` in `graph()`. (c) A line in the component log.
   Not `waiting_for`: `graph_state` and `runtime.rs` read it as "not started". Not `needs_fixing` of `audit`:
   `startedHasNoCause` forbids it. The words and the call site need a yes too.
2. **`beginOrFinishLoad` hides which step it was.** The script reads `mbt::actionTaken` and
   `mbt::nondetPicks`. From Quint's TypeScript source, both are lost in the inner `any`; not run, and the Rust
   backend not read. (a) The model gets two named actions, as `unit_flow.qnt` has `begin`. (b) The script
   finds the component whose phase went to Ready: from New it is `begin`, from Loading `finishLoad`.
3. **The landing.** The model patch without part 1 turns tests of `graph-flow/` red, because they read
   `lib/spec/*.qnt`. Part 1 without part 2 makes each `settle` with such a wait an error. So patch, 1 and 2
   land together; 3 can follow. Part 2 meets `s7-9` in `world.rs`. (a) After its merge. (b) Before it.
4. **What the sender sees of a waiting reader** (S7). Today `Activity::Loading`, also for a loaded one. The
   models have no word for it. (a) Leave it. (b) `WaitingForSender`, whose text cites S1.
5. **When a load is "done"** for a reader with a provider: `LoadOutcome::Done` at the end of the data, or with
   the place as today? `Event::Ready` says "has its starting data". No model has either.
6. **Two reasons at once in a logged graph**: no object, and a sender not stored (A15). The model has only
   "refused". Suggested: the object first.
7. **The header of the patched `graph_flow.qnt`** says that DrasiLib differs from G10 today. Not true after
   this step, and the engineer may not change a model.
8. **Survey and code**: no disagreement found; no survey speaks of this wait.
