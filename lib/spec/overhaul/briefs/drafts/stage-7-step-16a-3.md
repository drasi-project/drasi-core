# Stage 7, step 16a, part 3: the engine names the components without a plan

Short: `ctl/` = `lib/src/graph/engine/controller/`; `gr/` = `graph-runner/src/`. A *plan* is the
`ComponentPlan` that the runner needs of a component: its ports, its way to start, its sizes.

## What this step is
The example: a logged graph `orders` -> `big-orders` -> `email` with the store `disk`. A first process ran:
the log has data of all three. A new process begins, and the plugin of `big-orders` is not installed.

**Today.** The engine begins on a log with data (part 1), but not while one component has no plan: it makes no
runner, closes the log, and all three wait. Since part 2 the runner can keep `big-orders` as a **place
holder** made from its stored rows. The engine does not yet: `whole_graph` gives an empty `without_a_plan`.

**The design.** `lib/spec/rules/computation-graph.md`, P4, P10, L4 and LG2 to LG5. Read them first. In
`lib/spec/graph_flow_logged.qnt`:
- `crash`: every node is Pending without an object, and its data stays.
- `follow`: a new object of a component that the graph `keeps` changes nothing in the flow
  (`aNewObjectGoesOn`). Only the state `NotInGraph` gives the event "erased" (`objectEvent`).
- `begin` with `waitsForAnObject` (G10): only a reader without a place waits for the object of its sender.
  `email` has its place on `disk`, so it reads on.
- This model has no plugin. In `lib/spec/dependency_wait.qnt` a component without its plugin is Pending
  (`cannotBeBuiltIsPending`).

**This step** ends the interim rule. The runner gets `orders` and `email` with their plans and `big-orders` in
`without_a_plan`. `orders` and `email` run with their data, `email` reads what the buffer of `big-orders`
still has, and `big-orders` is Pending with its cause until its plan is there. **The next step (16b)** makes
the waits, the switch, the removals and the changes of ports and inputs whole.

## What is there
**The desired graph** (`ctl/data_flow.rs`).
- `desired_flow` gives `DesiredFlow { wanted, inputs, left_out }`. `LeftOut` has only `name` and `why`.
  `inputs` lacks each connection with a component that is left out, and the edges of bootstrap providers.
- `Places::follow` treats a member that is not in `wanted` as one that left: `Runner::leaves`, then
  `Runner::remove`. For a member whose ports differ it disconnects and calls `remove`. **On a place holder
  `leaves` and `remove` both erase the data.**
- A `Member` with `is_taken: false` is one that the runner refused; `Link::graph_side` gives its `problem`.

**The start with the log** (`ctl/data_flow/logged.rs`). `makes_the_logged_runner` first gives the graph to a
trial runner without a log (`Places::follow`). `refused` lists what that one refused: components, and also
connections. With data, any entry in `left_out` or `refused` gives `NotBegun { can_pass: false }`. `log_opens`
opens nothing when `wanted` is empty.

**Why a component has no plan, its state once a runner is there, and what brings the plan:**
- Its type is not registered (`desired_flow`). Pending, `DependencyWait::ComponentType` (`absent_for`). Only a
  later process brings the plan.
- It waits for an open all-or-nothing change (P11; `desired_flow`). Pending, `ItsChange`. The apply brings the
  plan: it calls `follow_graph`.
- Its ports cannot be read (an `Err` in `wanted`). Pending with a `Need` if a setting has no value
  (`unmet_needs`); else CreationFailed with the reason. A new definition or a later process brings it.
- The trial runner refuses its plan (`Runner::add`; in `refused`). CreationFailed with that reason. A new
  definition, or its bootstrap provider, brings it.
- The graph has no settings of it (`desired_flow`). No way for a host to reach this was found.

No reason: an absent resource or a need that is not met. `desired_flow` asks for neither, so such a component
has a plan and waits with it. A supplied object has a type only while its process lives
(`src/application/supplied.rs`); a logged graph refuses such objects from 16c on.

**In one process** no other type comes (`Driver::effective_types`), so a missing plugin comes only with a new
process, and there `Runner::logged` gets the plan at the start. A component that waits for its change is new,
so it comes with `Runner::add`. `gets_its_plan` is left for a new definition that repairs the ports or the
plan. That change loses the data where the ports or the flow differ (`plan_by_loss`, `ports_change`).

**The five words of `WithoutAPlan`** are in the node: `descriptor.id()`, `name`, `role.into()`, and
`descriptor.flow()` for the start and the window (see `component_stores::plan`). The switch is on (part 1).

**The runner** (`gr/runner.rs`, `gr/beginning.rs`, `gr/world/without_a_plan.rs`), read in the code:
- `WholeGraph { components, without_a_plan, inputs, open_erases }`. `inputs` is every connection, also with a
  component without a plan at an end. One in the list that the log lacks is not in the graph
  (`UnknownComponent`), and comes with `add`.
- `gets_its_plan(plan)`. The same OUT and notice ports and the same role: it goes on. Otherwise it and its
  readers that have run begin again in this one call, and a reader that is not at rest is `ReaderHasRun`.
  Another way to start or window is `OtherDefinition`. A connection without its port is `NoSuchPort`. It can
  answer `WaitsForTheStore`. A refusal has written nothing.
- `inputs_not_connected()`; `connect` takes an input from that list, and so does `remove` of an end.

**What the runner answers to the engine for a place holder:**
- `graph_side`, `built`, `built_with`, `runs`, `settings_changed`: `HasNoPlan`. The engine must not come here.
- `prepares`: `HasNoPlan`. `new_place` needs an object, so it does not come; `checks_place` may ("Decided").
- `command`: `HasNoPlan`. `has_again` must not call it; `set_flow` (`FlowView::command`): open point 5.
- `connect`: `HasNoPlan` with it as the reader, or for an OUT port that it lacks. That is a wait, no failure.
- `renamed`, `names_provider`, `flow_of`, `ports_of`: they work. Call them as for any member.
- `leaves`, `remove`: erase it; `HasAReader` while it is read. Only when the definition lacks it.
- `disconnect`: `ReaderHasRun` for a reader with data. Keep the input, as today.

**The connections.** `check_connection` (`ctl/deploy.rs`) says Ok when the reader has a place and the type of
the sender is not registered. For every other reason it asks `DataFlow::connected`, which refuses an input in
`Places::unconnected`; then the reader is Blocked with a terminal failure (`record_refused_connection`).

**The tests of part 1** (`ctl/tests/logged.rs`). A second `shop.starts()` of a `Shop` is a new process with
the same IDs. The closure `without_the_type` in the `lg2_...` test makes a builder without `Counted`.

## Tasks
1. **The desired graph says all that it knows of a component without a plan**: the five words of
   `WithoutAPlan`, and every connection of the definition, also those with such a component at an end. The way
   from the flow settings to `Start` and the window is in one place, for a plan and for `WithoutAPlan`. A
   memory graph gets from it exactly what it gets today. Files: `ctl/data_flow.rs` (`desired_flow`,
   `DesiredFlow`, `LeftOut`, `follow_graph`), `lib/src/graph/component_stores.rs`.
2. **The runner begins with the whole definition.** Each component is once in `components` or once in
   `without_a_plan`, for every reason above, also for one that the trial runner refuses. `inputs` has the
   connections between components with a plan that the trial took, and each connection with a component
   without a plan. The interim rule goes, with its text and what loses its last user (look at `can_pass`). A
   new definition stays a reason to try a log at once that did not begin. Connections that cannot be made
   between known ports: open point 2. Bootstrap providers: open point 1. File: `ctl/data_flow/logged.rs`.
3. **After the start the engine knows its place holders.** A component of the list that the runner has
   (`flow_of` answers) is a member of `Places` that is marked as a place holder: it has a mailbox, also in the
   map that the postman reads, and it keeps the reason why it has no plan, so its build can say it. One that
   the runner does not have is no such member, and comes with `add`. `Places::inputs` has the inputs that the
   runner has: those that were given, without `inputs_not_connected`. Files: `ctl/data_flow/logged.rs`,
   `ctl/data_flow.rs` (`Member`).
4. **No follow erases a place holder that the definition has.** `Places::follow` makes for it only the calls
   that the list above allows:
   - It has no plan still: its name follows the definition, and so does the bootstrap provider that it names
     (else `remove` of a provider that left is refused). Its inputs stay.
   - The definition lacks it: it leaves as any member does (`leaves`, then `remove`), and that erases it
     (LG3). While `email` keeps data of it, `remove` answers `HasAReader`, and it is asked again, as today.
   - Its reader or its sender leaves: as for a component at rest that has data. `email` goes, and `big-orders`
     keeps its data. `orders` goes, and the input stays in the runner because `disconnect` is refused.
   - An input that waits for a plan is a wait and never a failure of `email` or of `big-orders`.
   - File: `ctl/data_flow.rs` (`Places::follow`, `unnames_providers`, `has_again`, `DataFlow::renamed`).
5. **The plan comes in the same process.** `Places::follow` calls `gets_its_plan`, then `connect` for each
   input of the definition that is not made yet, also those of its readers. The build and the start come by
   themselves, as for any component that waited. The mailbox stays the same one, because it knows if a change
   has lost the data (`begins_again`): `Wired::built` then gives `false`, else `true`.
   - Other ports: the runner erases it and its readers in that call, and the engine does nothing more.
   - `WaitsForTheStore`: it stays a place holder and a member, is in `without_room`, and is asked again when
     there is room. Today the code removes the member there.
   - Any other refusal is the `problem` of the member. The data stays, and the next follow asks again.
   - File: `ctl/data_flow.rs` (`Places::follow`).
6. **`orders` and `email` do not wait for `big-orders`** (P4), and only `big-orders` has a cause: its plugin.
   The present code gives this once there is a runner. Change `ctl/deploy.rs` (`check_connection`) only if a
   stored connection of a place holder is refused there.
7. **An all-or-nothing change is not blocked by the log** (open point 3 of part 1). Today, when `audit` is
   added while the graph waits, `audit` has no plan, so the log does not begin; its new object waits for the
   log, so the change is put back at its limit. After task 2 the runner begins without `audit`, and the apply
   brings it with `add`. Tasks 1 to 3 should be enough.
8. **A graph in which no component has a plan opens its log** (open point 4 of part 1). Today `log_opens` asks
   if `wanted` is empty, so the log stays closed and every cause also says "the log of the graph is not open
   yet". After this step only a graph without components opens no log. Each component then names its own
   plugin and nothing else, and nothing is erased. File: `ctl/data_flow/logged.rs`.
9. **The words.** The head of `ctl/data_flow/logged.rs`; the comments of `LeftOut` and `follow_graph`; in
   `lib/AGENTS.md` "It is never begun from a part of the graph" and "a log that has data is not begun on".

## Decided for you
- `choices.md`, "The runner keeps a component that has no plan at the start": a place holder "is a component
  of the plan that is at rest and has no object", and when the plan comes "the result is the same as if the
  plan had been there at the start". Use this rule where a case is not named here.
- The same entry: a plan with another start or window "is refused, and the data stays"; an input that the log
  lacks is connected "when the plan has come"; other OUT ports begin again (G6).
- `choices.md`, "The place holder of the runner": the first write changes the switch and its time in the state
  row of `big-orders`, and no other row of it. So no test compares that row.
- In an all-or-nothing change another plan in a logged graph is "a build that failed, so the change is put
  back" (`choices.md`, stage 6, step 8, pick 7). So `checks_place` stays as it is.
- The memory graph does not change: a component without a plan is not in its runner, and comes with `add`.
- `kind: logged` stays refused for a host, so all tests are in `ctl/tests/logged.rs`.

## Not in this step
- 16b: the switch after a restart; an erase that a crash cut (`open_erases` stays empty); a wait of `leaves`,
  `remove` or `disconnect` for room; other ports or inputs of a component that has data, also of a place
  holder; a component that had a plan in this process and loses it.
- `graph-runner/`, `graph-flow/`, any model or rule.
- `ctl/reconcile/`, `ctl/{completion,switch,observations,event_loop,handle_requests,dependencies}.rs`,
  `ctl/{open_change,component_log}.rs`, `lib/src/graph/{runtime,engine,instance}.rs`,
  `lib/src/graph/component/lifecycle/model.rs`, `lib/src/lib_core.rs`, `lib/src/lib_core/api.rs`,
  `lib/src/status.rs`, `lib/src/management/`: others have them. If you need one, tell `main`.

## Tests
On `Shop::new("kind: test.continuous-model/counted")`. "Without the plugin": as `without_the_type` builds.
- `lg2_a_component_without_a_plan_keeps_its_data`: replaces
  `lg2_a_graph_with_a_component_without_a_plan_waits_and_erases_nothing` (a line in `deleted-tests.tsv`).
  Second process without the plugin: `orders` and `email` run, the one cause is `Problem::PluginMissing` of
  `big-orders`, its own rows (`all_rows`) and count (`indexed`) are as before, and `orders` sends one more.
  Third process with it: `email` gets that order once (LG2, P10, `aNewObjectGoesOn`).
- `p4_a_reader_goes_on_beside_a_sender_without_a_plan`: `email` was stopped while one more order went through
  `big-orders`. Without the plugin it reads that from the buffer, once, in the same epoch (P4, LG4).
- `p10_a_component_without_a_plan_is_kept_over_two_processes`: two processes without the plugin, then one with
  it: the count, the numbers and the epoch go on (P10).
- `lg3_a_component_without_a_plan_that_is_removed_is_erased`: `remove_component("big-orders")` without the
  plugin. The log has nothing of it, and all of `orders` (LG3, "erased"). From the end of the replaced test.
- `lg5_a_component_that_the_log_lacks_comes_with_its_plan`: a fresh log without the plugin, then a process
  with it. `big-orders` runs, and nothing has failed (LG5).
- `g6_a_plan_that_comes_with_a_definition_begins_again`: the second process has another type of the same kind,
  whose `ports` refuse the stored settings (make it in the test module). The rows stay (P10). A new definition
  repairs the settings, and `big-orders` begins again in that process and runs (G6).
- `l2_a_plan_that_comes_waits_for_the_store`: the same with the store held (`hold_stored`). Nothing fails, and
  it goes on when the gate opens (L2). If the gate holds the change before the follow, leave it out.
- `u57_a_change_is_applied_while_a_component_has_no_plan`: without the plugin, `audit`, which reads `orders`,
  is added all-or-nothing. It runs, and `big-orders` keeps its data (unit rule 57, P11).
- `lg2_a_graph_without_any_plan_erases_nothing`: a builder with none of the types. Each component is Pending
  for its own plugin only, and the rows stay. The next process has all types and goes on (task 8).

## Open points for main
1. **A planned reader whose bootstrap provider has no plan** (`big-orders` loads from `history`). The doc of
   `WholeGraph::components` says `Start::FromMissingProvider`. Then `Runner::runs` answers `WaitsForProvider`,
   also for a reader that has loaded, and `Wired::work` makes that a terminal failure; P4 says that such a
   producer changes nothing. The code of `World::planned` lets a plan name a place holder. A: name it, and on
   `UnknownComponent` try again with the missing one (`unnames_providers` must then keep it). B: always the
   missing one; the reader does not run. C: the reader goes into the list too. A memory graph has a like
   fault: `Runner::add` refuses the reader. Repair it here? The answer needs one more test.
2. **A connection that the ports do not allow, at the start** (a new plugin version lacks the port). K2, T2,
   P7: the reader is Blocked. G6: other ports begin again. No join of the models has it (`MISFITS = Set()`).
   A: leave the input out; the reader begins again. B: keep the interim rule for this case. C: name the reader
   without a plan, so its data stays. With a place holder at the other end the trial does not see it, and
   `Runner::logged` refuses the whole graph (`NoSuchPort`) when the log has that input.
3. **What a host sees at `OtherDefinition`.** `choices.md`: the data stays, and the change is 16b's. A:
   CreationFailed with the text of the runner (task 5 gives this). B: Pending with a cause. C: erase and begin
   again, because the change was a loss of the data; no call does that while `email` reads it.
4. **`ReaderHasRun`: other ports while `email` runs.** By my reading of `ctl/reconcile/preview.rs`, `email`
   gets a new object in such a change and may be at rest; I did not run it. If not: A, the problem stays until
   the next follow; B, 16b stops the reader first.
5. **`set_flow("big-orders", ..)`.** G3, LG5: a switch can be set in any state. The code answers
   `DrasiError::Internal` (`HasNoPlan`). 16b keeps the switch. Smallest change before that: one arm in
   `lib_core/api.rs`, a forbidden file.
6. **A sender with unreadable ports that the log lacks.** Its reader is Blocked with a terminal failure
   (`DataFlow::connected`), also in a memory graph; for a missing type it is not. Should both be the same?
7. **Findings 16 and 21.** This step changes `Member`, `DesiredFlow`, `LeftOut`, `follow_graph`,
   `desired_flow`, `Places::follow`, `unnames_providers`, `has_again` and `DataFlow::renamed`. Both steps
   change `Places::follow`, so one goes after the other.
8. **The size**: about four hours, an estimate. A cut: task 5 with `g6_...` and `l2_...` goes to 16b; until
   then such a component stays a place holder and says why.
9. **Text and code differ.** The task expects Pending for refused settings; the code gives CreationFailed.
