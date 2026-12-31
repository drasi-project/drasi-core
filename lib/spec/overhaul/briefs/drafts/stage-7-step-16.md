# Stage 7, step 16: a logged graph with data, under DrasiLib
Short: `ctl/` = `lib/src/graph/engine/controller/`. `rec/` = `ctl/reconcile/`.

## What this step is
Example: `orders` -> `big-orders` -> `email`, with `graph: { kind: logged, stateStore: disk }`.

**Today.** The engine opens the log of `disk` and makes the logged runner, but only for a log with no data.
After a restart all three components wait for ever. Some calls to the runner do not wait when `disk` is
behind. No host can declare such a graph.

**The design.** L1 to L6, A13 to A16, LG1 to LG6. In `graph_flow_logged.qnt`:
- `crash`: every node is Pending, with no object. The data is as `disk` has it (`awake` of `lcg.qnt`). A
  component whose beginning `disk` does not have begins again, with the same epoch (LG4).
- `follow`: a new object of a component that stayed changes nothing in the flow (LG2, `aNewObjectGoesOn`).
  "erased" releases the places of a component that left, through the line (LG3,
  `aComponentThatLeftTheGraphHoldsNoPlace`). Until the flow has followed, only `diskStep` happens (LG1).
- `command`: the user's switch is set at once (LG5). It goes on the line when the component is Running.

**The step makes** this true under DrasiLib, and then lets a host declare `kind: logged`. Step 18 gives the
kit `.logged()` and `restart()`. Step 19 has the rule tests and the crash runs through the public API.

**The cut: three steps, one engineer after the other.** `kind: logged` stays refused until the end of 16c.
- **16a, a start with data** (tasks 1 to 5). `ctl/data_flow/logged.rs`; `ctl/data_flow.rs` (`Wired`, `Link`);
  in `graph-runner/src/`: `beginning.rs`, `runner.rs`, `stored_form.rs`, `world/from_store.rs`.
- **16b, waits, new objects, removals** (6 to 13). `ctl/data_flow.rs`, `ctl/data_flow/logged.rs`;
  `lib/src/lib_core/api.rs` (`set_flow`); `lib/src/management/` (open erases, the switch).
- **16c, what a host reads and declares** (14 to 19). `lib/src/status.rs`, `lib_core/api.rs`,
  `lib_core/api/state.rs`, `definition/`, `management/`, `builder.rs`, `builder/graph.rs`;
  `components/contracts/src/definition/removed.rs`.

**Places in files of the two other engineers.** R = the third step of the repairs. W = the join's window. "If"
= it depends on an open point.
- 16a, R: `ctl/launch.rs`, `Operation::Create` (`built(kept.is_some())` and `built(false)`): the first build
  must not erase. Not needed if `Wired::built` decides it.
- 16a, 16b and 16c, R: `ctl/tests/logged.rs`, the unit tests.
- 16a, W: `graph-runner/src/world.rs` (a plan that comes later) and
  `graph-runner/tests/runner/begins_from_store.rs`.
- W, if way B of point 2: `graph-flow/src/log.rs` (16a). If way A of point 8: `graph-runner/src/world.rs`
  (16b).
- 16b, R: `Places::follow` in `ctl/data_flow.rs`.
- 16b, R: `rec/preview.rs`, `ctl/switch.rs` (`gives_place`), `ctl/staged.rs`, `ctl/open_change.rs`: they plan
  an exchange with other ports or inputs, which a logged graph refuses.
- 16b, R, if needed: `ctl/launch.rs` (the block of `Leaves`) and `rec/waits.rs` (`stop_instance`), to tell a
  loss of data; `ctl/dependencies.rs` and `ctl/event_loop.rs`, to call again when there is room.
- 16c, R, if a change of kind is accepted: `rec/commit.rs`. If a failed store is opened again:
  `ctl/event_loop.rs`.

The order that follows: 16a can run beside R if it leaves `ctl/launch.rs` alone and R leaves
`ctl/tests/logged.rs` alone, but it needs W's `world.rs`. 16b comes after R.

## What is there
### The start
- `makes_the_logged_runner` (`ctl/data_flow/logged.rs`) refuses when `log.stored_through() > 0` ("the store
  has data of this graph .."). Else it tries the graph on a runner without a log, leaves out what that one
  refuses, and calls `whole_graph(.., Vec::new(), |_| true)`: no open erase, every switch on.
- `desired_flow` (`ctl/data_flow.rs`) leaves out a component that waits for its change, and one whose type is
  not registered. One whose ports cannot be read is there with an error.
- `Runner::logged` (`graph-runner/src/runner.rs`) can begin from data. What the log has and the given graph
  lacks is erased by the first write (`left_in`, `graph-flow/src/log.rs`). `with_other_ports` there makes a
  component begin again when its inputs or OUT ports are not those of the log. So if `big-orders` is left out,
  its data goes, and `email` begins again too, because its input is missing.
- `WholeGraph` (`graph-runner/src/beginning.rs`) has no list of components to keep. `World::planned`
  (`world/from_store.rs`) makes a node only from a plan. The stored rows name ports and inputs, not the role.
- `kept` is empty in a new process, so `ctl/launch.rs` calls `built(false)`, which erases. `Runner::built`
  with `true` goes on from the data also in a new process (LG2).
### The waits (the helper is `Running::calls` or `has_room`, over `Runner::with_room`)
- In `Places::follow` these calls do not use it: `command`, `leaves`, `disconnect`, `forgets`
  (`Runner::remove`), `sender_is_back`, `renamed`, `names_provider`. For `add` and `connect` the component
  goes into `without_room`, and `log_goes_on` follows again when there is room.
- "Wait" is lost there: `leaves` is only logged, and `has_left` is set already, so `follow` does not ask
  again; for `disconnect` it reads as "the connection stays"; `sender_is_back` logs "does not go on"; for
  `forgets` of a component that was added again it becomes the component's problem.
- `DrasiLib::set_flow` calls `FlowView::command` once. "Wait" becomes `DrasiError::Internal`.
- `renamed` and `names_provider` put nothing on the line and never answer `WaitsForTheStore`.
- `prepares` and `built_with` are refused in a logged graph (`NotInALoggedGraph`, `world/exchange.rs`). The
  planning in `rec/preview.rs` does not ask if the graph is logged, so `DataFlow::new_place` fails for good.
### Objects and removals
- `Runner::built(.., keeps_data)` exchanges two objects with the same plan. With `false` it erases.
- `Wired::disposed(Leaves::Nothing)` calls `object_gone`, which keeps the data in a logged graph (LG2). The
  `built(false)` after it erases. A crash in between finds the old data.
- `Runner::remove` works only when the erase is on the line (`GraphError::IsNotErased`).
- The journal keeps an accepted update with its loss until `complete_updates` (`management/journal.rs`).
  Nothing in `lib/src` fills `open_erases`.
- The pruning of old owners (`management/pruning.rs`) does not know the log. RocksDB does not list logs as
  owners.
### What a host sees
- `InstanceStatus` (`lib/src/status.rs`) has nothing on the store of the log. `Runner::line()` has it:
  `LineNow { steps_behind, not_stored, waiting, call_waits }`, or the error `StoreFailed`. Only tests read it.
- `lib/src` does not name `StoreFailed`. `log_opens` opens nothing while there is a runner, so a store that
  failed is not opened again in this process.
- `Check::graph` (`definition/compatibility.rs`) refuses `kind: logged`. The permission `runs_a_logged_graph`
  is also in `compatibility/host.rs`, `builder.rs`, `config/runtime.rs`, `graph/runtime.rs`,
  `management/runtime/basis.rs`, `test_fixtures/instance.rs` and `ctl/tests/logged.rs`.
- `publication`, `admission`, `delivery` and `recovery` of a component share the text `WHOLE_GRAPH` in
  `removed.rs`. It says "take it out" and does not name `graph`.
- An object of the program is a `Factory` (`ComponentConstruction::is_supplied`, `graph/engine/topology.rs`).
  So `Check::reconstruction`, which looks for `External`, does not see it.
- A merge with another `graph` is refused (`not_as_stored`, `definition/compile/whole_graph.rs`). For a full
  definition I found no refusal: the commit copies the choice, and `follow_graph` ignores it.

## Tasks
### 16a
1. A log with data is begun on. The components are Pending, are built, and go on with the places, state and
   numbers that `disk` has (LG4, L4). One whose beginning `disk` lacks begins again.
2. The first build in a new process keeps the data: the runner gets `built(.., true)`. So does a new object
   after a failure or after a resource came back (LG2). `false` is only for a component that is to begin
   again. A memory graph behaves as before.
3. A component of the definition without a plan at the start keeps its data, its buffers and its places (LG2,
   P10). Example: the plugin of `big-orders` is missing. `email` does not begin again for it, and `big-orders`
   goes on when its plan comes. This holds for each cause: no type, unreadable ports, a wait for its change, a
   refusal of the trial runner. `WholeGraph` tells the runner; the way is point 2.
4. What the definition no longer has is erased by the first write (LG3), and nothing else is.
5. A `disk` that opens past its limit, or panics in `open_log`, fails no component. All wait, name `disk`, and
   the engine tries again (T2). An `open_log` that was given up does not block the next try.
### 16b
6. "Wait" is never taken for a refusal. What `Places::follow` could not do for want of room is done when there
   is room, without a new change of the host (LG1).
7. A stop or a dispose that waits for `disk` goes on when there is room, and else ends by its own time limit,
   as any other. `set_flow` waits for room too. A shutdown ends each wait.
8. A switch is after a restart as the user left it (A13, LG5). `switched_on` of 16a stays `true` until here.
   How it is kept is point 1.
9. A new object that keeps its data goes on, and no reader loses its place (LG2). One that loses it begins
   again on the line, and its readers restart (B7).
10. An erase that a crash cut is done in the next process before anything else of the component (LG3,
    `open_erases`). An update that loses data is not marked complete before `disk` has the erase.
11. A change of the ports or inputs of a component that has run ends as point 3 says.
12. A removal: `email` leaves, its erase goes on the line, and `disk` has nothing of it afterwards. If `email`
    is added again meanwhile, it waits, has no failure, and begins again with a new epoch (LG3).
13. The pruning of old owners leaves the log alone, and its report says nothing false about it.
### 16c
14. `status()` of a logged graph says how far `disk` is behind and the most it may be; or that it is not open,
    or has failed, and why. A memory graph has none of it. The words are point 6.
15. A store that failed fails no component. It is a cause in `needs_fixing`, and the components wait for it.
16. A logged graph refuses an object of the program (L5) at every door: the builder, a request that adds one,
    and a change to a logged graph of an instance that holds one. The text gives the reason: DrasiLib cannot
    build it again (unit rule 45). Functions of the program (`on_change`, `with_component_fn`) work.
17. A change of the kind, store or `stepsBehind` of a running instance has one clear answer (point 4).
18. The four removed keys name the key `graph`.
19. Last: `Check::graph` and `runs_a_logged_graph` are gone, with the test
    `m1_a_logged_graph_is_refused_at_both_check_points_until_it_can_run` and every "not built yet".

## Decided for you
### choices.md, "The three answers that stage 7, step 16 needs"
- Loss at a switch: "the component begins again, as a complete restart on the line of writes, and a put-back
  after that loss does not bring the data back" (unit rules 60 and 61).
- `set_flow`, a start, a stop: they return "when the graph has taken it and the configuration has it; the line
  of writes follows". They do not wait until `disk` has it.
- "A store that fails ends the graph and fails no component." `status()` and `needs_fixing` name it.
### choices.md, the picks of stage 7, step 15
- "A runner is never made from a part of the graph so that the first write erases the rest." (4)
- The whole graph waits for its store (5). A log that survives nothing meets the need (6).
### Others
- In an all-or-nothing change, another plan in a logged graph "is a build that failed, so the change is put
  back" (choices.md, stage 6, step 8, pick 7).
- A connection changes only for a reader that keeps nothing: it is erased through the line first (choices.md,
  "A connection of a logged graph changes only for a reader that keeps nothing").
- An error of a reader stays with its data, and a new object does not end it (LG6).
- The switch has no key in a definition and is an operation (choices.md, `set_flow`).

## Not in this step
`.logged()` and `restart()` of the kit (18). Tests through the public API (19). Replay and benchmarks (20).
The deletion of the database of a graph (plan, item 6). Isolation groups. Any change of a model or a rule.

## Tests
The scripted store (`components/scripted/src/state_store.rs`) can fail a write, crash at or after one, hold a
write or its answer, count writes and `restart()`. It cannot hold or panic `open_log`: wrap it in the test
module. A new process is a second instance on the same store, with the same component IDs (point 5).
### 16a (`ctl/tests/logged.rs`; the runner's part in `begins_from_store.rs`)
- `lg4_a_start_with_data_goes_on`: replaces `lg2_a_log_that_has_data_is_not_begun_on` (`crash`).
- `lg4_a_load_that_was_cut_begins_again`: with the same epoch (`awake`).
- `lg2_a_component_without_a_plan_keeps_its_data`: a missing plugin comes later; `email` goes on.
- `lg2_an_object_after_a_failure_goes_on`: `aNewObjectGoesOn`.
- `lg3_what_the_definition_lacks_is_erased_at_the_start`: LG3, LG5.
- `t2_a_log_that_opens_too_late_is_tried_again`, `t2_a_panic_of_open_log_fails_no_component`: T2.
- `l4_a_new_process_over_rocksdb_goes_on`: L4 on a real store (plan, item 13, open b).
### 16b
- `lg1_a_change_waits_for_the_store`: a held write, a removal; all is done after the gate opens (`follow`).
- `l2_set_flow_waits_for_room`; `lg5_a_switch_that_is_off_stays_off`: `aComponentThatTheUserStoppedIsOff`.
- `lg2_a_new_object_that_keeps_its_data_goes_on`: LG2. `u61_a_put_back_after_a_loss_begins_again`.
- `lg3_an_erase_that_a_crash_cut_is_done_first`: a crash at the write of the erase.
- `lg3_a_component_added_again_begins_again`: while its erase is on the line.
- `l2_a_stop_waits_for_the_store`: it goes on after the gate opens, or ends by its own limit.
### 16c
- `l2_status_says_how_far_the_store_is_behind`: L2. `l1_a_store_that_fails_is_the_cause`: L1.
- `l5_a_logged_graph_refuses_an_object`: each door. `m1_a_function_works_in_a_logged_graph`: M1.
- `m1_another_kind_for_a_running_graph_is_answered`: task 17. `m1_the_removed_keys_name_graph`: task 18.

For 18 and 19: a crash at every write of a whole run (L4) and these cases through the public API.

## Open points for main
1. **Where the switch is kept** (before 16b). A13 and LG5: by the configuration store, at once. The page,
   question 3: A (recommended) it is stored, with no revision; B every switch is on again. No code stores it,
   and the doc of `set_flow` says B. A needs a new record in the configuration store.
2. **How the runner keeps a component without a plan** (before 16a). A: a place holder made from its stored
   rows, with the role from the caller; `graph-runner/` only. B: the flow core gets a list of components to
   leave alone; `graph-flow/` too. Both need a call that gives the plan later.
3. **Other ports or inputs in a best-effort change.** A: refuse it before it is accepted. B: a build that
   failed; the old object goes on. C: erase the component through the line, connect, begin again (the docs of
   the runner). No model joins a change of a host with a logged graph.
4. **The kind of a running instance.** The page, question 2: A (recommended) yes, all begin again; B no, a new
   instance; C yes, data is kept. plan.md: "Later"; choices.md: "stays with the owner". Nothing is said on
   another store or `stepsBehind`. A stopgap for 16c: refuse a full definition as a merge is refused.
5. **IDs without a kept configuration.** Each seed gives new IDs, so the next process erases the whole log
   (LG3). plan.md: "Later", but 16c opens the door. A: refuse such a graph. B: IDs from names. C: only say so.
6. **The words in `status()` and `needs_fixing`.** The page has none. Do they say what "stored" survives?
7. **After a store failed:** A, the engine opens it again, as after `crash`; B, only a new instance does.
8. **When an erase is stored** (task 10). I found no call of `Runner` that says it for one component. A: a new
   one. B: wait until `line()` has nothing left. A crash between the two stores is "Later" in plan.md.
9. **The store entry of the log is removed.** The report: not refused (T3), and the open log stays in use.
   plan.md: "Later". A: refuse. B: close the log and wait. C: leave it.
10. **`with_graph(logged)` over a kept memory configuration** is ignored; only `seed_outcome()` tells (plan,
    item 14).
11. **LG3 says "Only a removal erases"**; the answer on a loss at a switch erases too. I followed the answer.
12. **16b is the biggest.** If it is over four hours, tasks 10, 12 and 13 can be a step of their own.

Where texts and code differ: the report lists `renamed` and `names_provider` as calls to wait for, but they
never wait, and `prepares` and `built_with` are refused, not late. The survey says that the core flow and the
runner cannot begin from data; they can now.
