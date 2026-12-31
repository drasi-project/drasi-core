# Stage 7, step 15: one store for the graph, under DrasiLib
"The rules" are `lib/spec/rules/computation-graph.md`, "the page" is `lib/spec/overhaul/call-sites.md`, "line
n" is a line of `lib/spec/rules/decisions.md`. `ctl/` is `lib/src/graph/engine/controller/`, `def/` is
`lib/src/definition/`, `mgmt/` is `lib/src/management/`. `[step 14: ...]` is what step 14 makes. `[OP n]`
waits for the answer to open point n.
## What this step is
Example: `orders` -> `big-orders` -> `email`, with the store `disk`. `big-orders` keeps state and an index.
**Today** the engine makes a memory runner for every graph. A component can keep its indexes in a store of its
own choice. Its state is in memory, so one that needs its state on disk waits.
**The design**: M1, L1, L2, C7, T2, D2, LG2 and LG5 of the rules, and lines 24, 41, 59 and 93.
- L1: "Each step of a component goes to `disk` whole: its state, its positions and what it sent."
- `lcg.qnt` has one `disk` for the whole graph. Its action `logged` puts a step on the one `line`, and `store`
  moves the first of the line to `disk`. `AHEAD` is `stepsBehind`. In `graph_flow_logged.qnt` a new object
  goes on from what the graph kept (`follow`), and a `crash` gives the whole graph back as `disk` has it.
**This step** opens the log in the one store of a logged graph, makes the runner with `Runner::logged`, and
takes the state, the index and the archive of each component from that log.
**Step 16** makes each later call able to wait. It adds a start with data, the switches, a removal, orphans on
the line and the state of the store in `status()`. `[OP 1: the line between 15 and 16]`
## What is there
**The runner is ready** (`graph-runner/src/runner.rs`, `beginning.rs`).
- `Runner::logged(runtime, options, LogOptions { log, steps_behind }, WholeGraph { components, inputs,
  open_erases })` is async and reads the log. A refusal has written nothing. `Runner::new` is sync and empty.
- "What the log has and this lacks leaves the log with the first write, with all of its data." (`WholeGraph`)
- Until the log has that first write every call has to wait. With `stepsBehind: 0` each call after a call
  waits too. `Runner::with_room` is the one helper that waits and calls again.
- A plan with `state` or `index` is refused (`RunnerError::HasItsOwnStore`). `prepares` and `built_with` are
  refused (`NotInALoggedGraph`). `ComponentPlan` has the role, so it knows each reaction (L3).
**The engine makes its runner too early for a log** (`ctl/data_flow.rs`).
- `follow_graph` is sync and cannot refuse. The first call that has a component makes the runner
  (`DataFlow::follow`, `Running::new`). When that fails, only the program's log says so.
- It is called in `deploy` (`ctl/deploy.rs`), `commit_desired` (`ctl/reconcile/commit.rs`) and
  `ctl/open_change.rs`. `realize_resources` (`ctl/reconcile/realize.rs`) constructs the stores after
  `commit_desired`. So the store of the log is not there when the runner is made today.
- `follow_graph` leaves out a component whose type is not registered, and one that waits for its change. One
  whose ports cannot be read is wanted, but without ports. None of the three has a `ComponentPlan`.
- `Places::follow` turns an error of a call into the problem of one component; so it would with "wait".
- `Graph::dispose` (`lib/src/graph/engine.rs`) closes the data flow, and the stores later.
**The store of a component** (`lib/src/graph/component_stores.rs`). `plan` gives the plan and a
`ComponentStore`. It is called in `Places::follow`, `DataFlow::new_place` and `DataFlow::checks_place`. It
names an index when the ports ask for one, and never `state`. `component_type::open_store` opens it before a
build. `Wired::disposed` closes it, and erases it when the component leaves.
**The needs** (`ContractType::unmet_needs`, `lib/src/graph/component_type.rs`). It reads the slot `state`:
nothing there, a store in memory, or a store on disk ("the graph cannot keep that in store `disk` yet"). The
engine asks it (`absent_for`, `ctl/dependencies.rs`), and so does check point 1 (`Basis::unmet_needs`,
`mgmt/runtime/basis.rs`), which knows only the stores of `known_stores`.
**The interface of a log** (`core-types/src/interface/graph_log.rs`): `GraphLogStore::open_log(graph_id)`
gives a `GraphLog` to one owner, and `AlreadyOpen` to a second. A log states its `durability`, and no archive.
**A store does not say that it can be a log.** DrasiLib holds each store as `Arc<dyn StateStore>`
(`QueryStateStoreResource`, `with_state_store`). `StateStore` (`core/src/graph/indexes.rs`) has no way to a
`GraphLogStore`, and nothing in `lib/src` names one.
| Store | `StateStore` | `GraphLogStore` |
|---|---|---|
| `RocksDbGraphStateStore` (`components/state-stores/rocksdb`) | yes | yes, survives as it states |
| `ScriptedStateStore` (`components/scripted`) | no, so DrasiLib cannot get it | yes, with an archive |
| `InMemoryGraphLogStore` (`core/src/in_memory_index`) | no | yes, volatile |
| `StoreInMemory` of DrasiLib, `InMemoryStateStore` of core | yes, volatile | no |
**A store that no component names is not in the graph.** `Compiler::use_store` (`def/compile/providers.rs`)
makes the entry of a store only for a component that uses it. The test `compile/tests/slots.rs` says it: "Only
stores in use have entries." So `disk` of a logged graph would never be constructed.
**An absent store of a component today.** `store_of` (`def/compile/slots.rs`) binds the ID: "A store that no
entry declares is bound by its ID, and waited for." The component is Pending with `DependencyWait::Resource`.
A store whose construction fails is a failure of the resource, and the graph tries again. No component fails.
**The ID of the graph** is the constant `INSTANCE_GRAPH_ID` (`lib/src/graph/instance/components.rs`) in every
instance. Two instances that share one store would open the same log. The ID of a component is a UUID.
**The older durability.** `lib/src/graph/recovery/` and `lib/src/graph/pipe/` have no file any more. The rest
is not of this step: `ComponentState` (`lib/src/graph/component/state.rs`), `TransactionGroup` and the
checkpoints of a bundle are step 20. `ComponentRecovery` is only in the Host SDK (stage 9).
## Tasks
1. **The engine knows the kind.** `[step 14: `GraphDefinition.graph` in `DesiredInstance`]` reaches the
   `Graph` with the store and `stepsBehind`. A graph with nothing said is a memory graph and works as today.
2. **The store of the log is a used resource of the graph.** The compiler makes its entry although no
   component names it. The graph constructs it, keeps it while the runner lives, and releases it last. It is
   in no slot of a component. A merge that does not mention it keeps it.
3. **A store says whether it can keep a log**, and gives its `GraphLogStore`. `[OP 2: the form]` RocksDB says
   yes. A store that says nothing cannot. The graph asks this in one place.
4. **The log is opened once for the graph**, after its store is there and before the first build. The name of
   the log is not the same for two instances on one store. `[OP 3]`
5. **One function makes the runner of a logged graph.** It takes the whole desired graph as `WholeGraph`: each
   bootstrap provider before the component that names it, and every connection. It never runs with a part of
   the graph. `[OP 4: a component without a plan]` It has a parameter for the open erases and one for the
   switches, so step 16 only fills them. Until then it gets none, and every switch is as the definition says.
6. **Until there is a runner, nothing is built.** Each component of the logged graph is Pending, and a finding
   names the store and what it lacks (T2, D2). No component is Failed for it, and the change is accepted. When
   the store is there the graph goes on by itself. `[OP 5]`
7. **`WaitsForTheStore` is never a problem of a component.** Where this step calls the runner of a logged
   graph it goes through `Runner::with_room`, behind one helper in `ctl/data_flow.rs` for step 16. `[OP 1]`
8. **No component of a logged graph has a store of its own.** Its plan names no `state` and no `index`. There
   is no `ComponentStore` to open, close or erase, at none of the three places that call `plan`.
9. **The log meets the needs.** In a logged graph `Need::IndexStore` and `Need::StateStore` are met by the
   store of the log, and no text says "the graph cannot keep that ... yet". `Need::Archive` is met when that
   store keeps one. If not, the component waits, and the text names the store of the log and `graph`, not
   `stateStore`. The engine and check point 1 give the same answer. `[OP 6: a volatile log]`
10. **The end.** `Graph::dispose` closes the runner, then the log (`Runner::close` does not), then releases
    the store. The same store can then be opened again in the same process. A graph whose runner was never
    made closes the log it opened.
11. **A memory graph changes in nothing.** The slots, `open_store` and the text about slice 5c stay for it.
12. **The words.** Root `AGENTS.md`: "DrasiLib makes memory runners only". `lib/AGENTS.md`: "no code of this
    crate follows `lcg.qnt`", "its state is always in memory". The headers of `component_stores.rs` and
    `state_stores.rs`.
## Decided for you
- "No component of a logged graph has a store of its own, so the plan of a component names none there, and one
  that does is refused." "No host reaches a logged runner before step 15." (`choices.md`, stage 7, step 10)
- "A logged graph begins with one call that takes the log and the whole graph" (`choices.md`, step 13).
- The controller must not write the wait and the second call by hand at each place (`choices.md`, step 9).
- The store states what "stored" survives, "never a rule of the graph" (`choices.md`, 54).
- "has it: the store of the log", for `Need::StateStore` (the page, 4.2).
- "A store that fails ends the graph and fails no component" (`choices.md`, step 9). The rest is step 16.
- "components in the mcg still have access to persisted state stores if they want to use them" (line 41).
## Not in this step
All of step 16. The state of a component of a memory graph on disk (slice 5c). `.logged()` and `restart()`
of the test graph (step 18). A log in Garnet (stage 10). Another kind or another store of the log for a graph
that runs, and isolation groups in a logged graph (the plan leaves them undecided).
## Tests
`[OP 1]` decides where. With (a) or (b) and the refusal of step 14, a host cannot build a logged graph. Then
they are unit tests in `ctl/tests/logged.rs`, on `test_fixtures/scripted.rs`, with the scripted store. With
(c) they use the public API and `TestGraph::from_yaml(...).with_host(...)`. A * needs a component that runs.
- `m1_a_memory_graph_opens_no_log`: `big-orders` with `stateStore: disk`; the store has indexes and no log.
- `m1_every_component_of_a_logged_graph_is_in_the_store_of_the_log`: no plan has a store of its own.
- `l1_a_step_is_stored_with_its_state_its_index_and_its_records` *: fail the write of a step of `big-orders`;
  the log has nothing of that step (`theLineOfWritesHoldsEveryStepInOrder`, L1).
- `l2_the_graph_is_no_more_than_steps_behind_ahead` *: hold the store with `hold_stored`; `Runner::line` says
  so for 0 and for 2 (`diskIsNeverMoreThanAheadStepsBehind`).
- `t2_a_logged_graph_waits_for_a_store_that_is_absent`: all are Pending; the store comes, the runner has all.
- `t2_a_log_that_does_not_open_fails_no_component`: another owner has the log; it goes, and the graph goes on.
- `d2_a_store_that_cannot_keep_a_log_is_named`: a store with only indexes; the finding says what it lacks.
- `c7_the_log_meets_the_need_of_a_state_store`, `c7_a_log_without_an_archive_leaves_the_query_waiting`: the
  second with RocksDB without its archive; each in the engine and in check point 1.
- `lg2_a_component_without_its_plugin_loses_no_data`: a log with data of `big-orders`, and its type is not
  registered; the log still has the data. `[OP 4]`
- `l1_two_instances_on_one_store_have_two_logs`. `p6_the_store_of_the_log_goes_last`: the log is closed, then
  the store is released, and a new graph can open it.
In the units: the compiler makes the entry of the store of the log; `plan` for both kinds. In place of
`.logged()` the tests need only a definition with `graph` and a scripted store that DrasiLib can take.
## Open points for main
1. **The cut between 15 and 16, and what a host gets.** `plan.md` holds 14 back until 16 and says nothing of
   15. The first write already makes every call wait, so without waits no component of a logged graph can run.
   (a) 15 makes store, log, runner, plans and needs. `logged` stays refused by step 14 (its point 1, (b)). 15
   can be merged alone. The * tests move to 16. (b) As (a), and 15 also takes the waits for build, start and
   stop of a fresh graph, so the * tests run; still refused to a host. 16 is smaller. (c) 15 has no refusal,
   and is merged only with 16. The code allows all three. One refusal, in `Check::run`, serves 14 and 15.
2. **How a store says that it can be a log.** No source decides. (a) A method on `StateStore` that gives its
   `GraphLogStore`, or none by default: one place, and `with_state_store` stays. (b) A second handle or a
   second builder method: two ways to give one store. (c) Each `StateStore` must be one: Garnet cannot yet.
   With (a) `ScriptedStateStore` must become a `StateStore` too. May this step write in that crate?
3. **The name of the log.** `open_log` takes "one graph", and every graph has the same ID. The instance ID and
   the graph ID together would do, but no text says so. An instance with a new ID then finds an empty log.
4. **A component of the definition that has no plan** (no plugin, unreadable ports, a wait for its change).
   `WholeGraph` would lack it, and the first write would erase its data. LG2 and P10 say that the data stays.
   (a) No runner until each has a plan: one missing plugin holds the whole graph. (b) `WholeGraph` also names
   components to keep as they are: a change in `graph-runner/`. (c) Until step 16 a log that has data is
   refused: safe, but it only moves the question. The plan sees no such case in its entry of step 16.
5. **The whole graph waits.** No model has a `disk` that is absent. T2 speaks of "the component that has the
   requirement". Task 6 reads it for all components of the graph. No text says so. Also: is `graph.stateStore`
   that no entry declares a wait or a fault (step 14, its point 4)? And a store that is known at once to be no
   log, such as `memory`: a wait as T2 says, or a fault? A plugin's store is known only when it is open.
6. **A log in memory.** `InMemoryGraphLogStore` is volatile. Does it meet `Need::StateStore`? The page says a
   logged graph "has it"; today's text says "it needs a store on disk". The scripted store states that it
   survives the end of the process, so the survey's reason not to refuse a store in memory is out of date.
7. **`Need::Archive`.** Neither a trait of the log nor the runner says if it has one.
   `StateStore::has_archive` can answer when one object is both. Else `GraphLogStore` needs the word
   (`core-types`, and every implementer).
8. **The survey against today.** `ComponentTypeFactory` is `TypeDescription`; `graph_log.rs` is in
   `core-types`; the plan has the role; the scripted store exists; pipes and recovery are gone.
9. **Places that assume a memory graph, and that neither step names:** `def/compile.rs` `store_named`,
   `stores_of`, `is_bound_otherwise` and `losing_a_store_in_memory` (no `stateStore` means `memory`);
   `mgmt/runtime/update_planning.rs`, the caller of `keeps_the_data` (a store without component users may
   change, so the store of the log could be exchanged); `lib_core/api/graph.rs` `resources` (`used_by` of
   `disk` is empty); `mgmt/warnings.rs` `not_known` (reads slots only); `ctl/data_flow.rs` `new_place`,
   `checks_place` and `Wired::built_with` (they need `prepares`; "until step 16" in `choices.md`, but not in
   the plan's entry of 16); `builder/query.rs` (its text: "else `memory`").
