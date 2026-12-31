# Stage 6, step 6c: build beside also when the flow side of a component changes

Short names: `ctl/` is `lib/src/graph/engine/controller/`, `rec/` is `ctl/reconcile/`, `gr/` is
`graph-runner/src/`. "Rule n" is a rule of `lib/spec/rules/drasilib-as-a-unit.md`; G6, B7 and so on are in
`computation-graph.md` beside it. `[S6]`, `[6b]`, `[G10]` mark work not read in its last form.

## What this step is
Example: `orders` -> `big-orders` -> `email`; `big-orders` has its data in the store `disk`. A change gives
`big-orders` a second input, `returns`. Or it gives it another OUT port, transform, buffer size or way to
start. Today `big-orders` is stopped and disposed before the commit. Only then is the new object built. During
the build nothing runs, and when the build fails `big-orders` has no object at all. The design:
- Rule 43: "The graph uses the staged object for every update that needs a new object." Rule 50: when the
  build fails, the old object goes on. Rules 36, 37, 40, 41, 42: build, switch, stores, failure, disposal.
- `lib/spec/unit_change.qnt`: `stage`, `switchStop`, `switched`, `nodeAfterSwitch`, `discard`. Its header
  (H2): a subscriber stays as it is through the switch.
- `lib/spec/unit_flow.qnt`, UF1 to UF5: a staged object takes no part in the flow. In `follow`, a new object
  that does not keep the data gives up its places and begins again.
- G6, B6, B7, P4: the new `big-orders` loads again. `email` keeps its object and restarts completely.
THIS STEP makes the staged build and the switch the way for these changes too. In the exchange the runner gets
the new plan, the new inputs and the new object as one step. The next step (8) keeps the old object for a
put-back. No model has a change of ports or connections at a switch: `unit_flow.qnt` lists it under
"Abstracted away". G5 and G6 for a new object are the rule here (choices.md, item 13). See open point 1.

## What is there
In the runner:
- `gr/runner.rs` `Runner::built(id, object, keeps_data)` is the exchange. A refusal gives the object back in
  `NotBuilt`. It has no plan and no inputs. `World::built` (`gr/world.rs`) checks first, then empties.
- `Runner::replan` (`gr/world/replan.rs`, `prepares_for`) refuses `HasRun`, `HasLeft`, `OtherRole`,
  `OtherPorts`, and `HasAnObject` for another flow definition. For such a definition it does `remove` and
  `add`, and the node gets a new number. A graph side given before is then dead (`gr/side.rs`).
- `Runner::disconnect` and `connect` reach `GraphFlow::change_inputs` (`graph-flow/src/graph_flow.rs`). It
  refuses a reader with an object, unless the object is `fresh` and at rest. A new object that begins again IS
  that, right after `built(.., false)`. So other INPUTS after the exchange need no new call.
- `GraphFlow::remove_component` refuses a component with readers or an object. `email` runs, so `big-orders`
  cannot be removed and added again. No operation of `graph-flow` changes a definition in place.
- `gr/world/sender_back.rs` changes the connection of a reader that has an object. It tries on a copy first,
  then reports "no object", moves the connection and reports the object. It needs a reader at rest.
- `Build` (`components/contracts/src/contract/build.rs`) lets an author ask the graph for one thing:
  `index()`. It answers from the plan that the node has (`World::index_of`, `gr/world/commit.rs`): the OLD one
  until the exchange. A new object that needs an index, where the old one needed none, cannot be built.
- `gr/world/notices.rs` `add_sender_of_notices`: a hidden source for the notice ports, made from the plan.
In lib:
- `lib/src/graph/engine/update_plan.rs`: `ports_change` is true for other ports, and other own `FlowSettings`
  (way to start, buffers, transforms, reorder window). `plan_by_loss` then answers a loss of data.
- `rec/preview.rs`: `begins_again` holds components with other inputs or other ports. They are in `replace`
  and are kept out of `beside`. `other_set` is also true for each READER of a component in `other_ports`. So
  today `email` gets a new object when `big-orders` gets another transform.
- `rec/execute.rs` disposes what is in `replace` before the commit. `rec/commit.rs` `commit_desired` calls
  `switch_to` for `beside`, then `follow_graph` at once: before the staged build and before the switch.
- `ctl/data_flow.rs` `DataFlow::follow`: a member with other ports or flow is removed from the runner and
  added again, with a new plan, store and mailbox. A refusal stays in `Member::problem` until the next change.
- `ctl/staged.rs` `launch_stage` takes the graph side of the present plan. `ctl/switch.rs` `advance_build` and
  `advance_exchange` drive the switch. `ctl/launch.rs` `take_place` closes the store, opens it, and calls
  `Wired::built`; it knows one store and one plan.
- `lib/src/graph/component_stores.rs` `plan` makes a new `ComponentStore` with each plan. Its `is_used` and
  `has_archive` come from the ports. So the new plan has another store object than the old one.

## Tasks: `graph-runner/`
Small, and away from the lines of the G10 engineer: one new file `gr/world/exchange.rs` (or
`gr/world/replan.rs`), the methods in `gr/runner.rs`, the texts in `gr/lib.rs`. The names below are proposals.
1. **Prepare.** `Runner::prepares(plan, inputs) -> Result<Prepared, RunnerError>`. It makes every check of the
   new plan and inputs that `add` and `connect` make, for a component that has an object and may run. It
   changes nothing. `Prepared::graph_side()` is the side for the staged build: `index()` answers for the NEW
   plan, and the side is good after the exchange. Before the exchange it can push nothing and take no part in
   the flow (UF1). Dropping `Prepared` leaves no trace.
2. **Exchange.** `Runner::built_with(prepared, object) -> Result<BuiltObject, NotBuilt>`. Same answers as
   `built` without the data. All refusals come first; then nothing has changed and the object comes back. It
   checks the plan and the inputs again, because the graph can have changed since `prepares`. Refused while
   there is work, without an object, for another role, and in a logged graph.
3. **What is true after it**, in one step under one lock:
   - The component has the new object, plan, inputs, index and transforms, and its state is empty (G6).
   - At no moment did it have no object: a reader that asks for its senders' objects never sees a gap [G10].
   - Its id, its switch (G3) and its name are as before. Its epoch is higher than before (C9).
   - Its SENDERS: its old positions are given up, so no sender keeps a record for it (`released`). It takes a
     place at the new senders when it starts, and not before (UF1, B1).
   - Its READERS keep their object, and those that run go on running. What waited for them from the old object
     is dropped, their place is Lost, and they restart completely (B7) without a call of the controller.
   - A component that names it as bootstrap provider names it still.
   - Its hidden sender of notices has the notice ports of the new plan.
4. **An OUT port that goes.** A reader of a port that the new plan does not have is named in a refusal of
   `prepares`, unless `inputs` or an earlier call has ended that connection. Open point 4 decides who ends it.
5. **The texts of `gr/lib.rs`**: the table of the calls gets both calls. The rows on other sizes, another way
   to start, changed connections and changed ports say what is true now, and so does the text of `replan`.

## Tasks: `lib/`
6. **The preview.** A component with an object whose ports, flow settings or set of inputs change is in
   `beside`. Its update loses the data, also when the preview makes the update itself. The path without a
   staged object stays for: a resource of the old object that leaves or is replaced under its name (P6), no
   object, a missing component type, another role.
7. **The readers.** `email` is not replaced because `big-orders` got other ports (open point 3).
8. **The data flow follows later.** For a component that will switch, `follow_graph` leaves the member, its
   store and its connections as they are, and keeps the new plan, inputs, ports and store as "waiting". The
   old object runs on with its old inputs. A newer definition takes the place of what waits. A definition that
   is again the one of the running object leaves nothing waiting.
9. **The staged build** uses the side of `Prepared`. A refusal of `prepares` is a failed build: rule 50,
   `Problem::UpdateNotBuilt`, and the old object runs.
10. **The exchange** closes the old store with a loss of data, opens the store of the new plan, and makes the
    exchange of task 2. The two are never open together (rule 40). Then the member has the new ports, flow,
    store and connections. A failure after the stop is one of the new object (rule 41). A second try of the
    exchange after such a failure gives the same result as a first one.
11. **After the exchange** the connections that only waited for it are made, for example `audit` on a new OUT
    port of `big-orders`, and `Bound` is published. No reader waits for the next change of a host.
12. **A sender that the same change removes** (`orders` goes, `returns` comes): `big-orders` runs on without
    it until the switch, and the flow forgets `orders` after the exchange. See open point 6.
13. **The words that go**: what only the older path used. Search `replace`, `begins_again`, `other_ports`,
    `rebind`. Correct `enum Rule` in `lib/src/test_support/reconciliation/checks.rs`
    (`ReplacedIsBuiltBeforeItStops`, `NotBuiltBesideRetiresFirst`) and, in `lib/AGENTS.md`, the bullets on
    reconciliation, the switch and `follow_graph`.

## Decided for you
- One path for every new object that can be built beside (rule 43; choices.md, "One path for a new object that
  cannot be built beside": "it is step 6c of the plan, which needs a change of the runner").
- "A component whose set of inputs changes gets a new object and begins again" (choices.md, item 13). Nothing
  cheaper, also when only one of three inputs changes.
- Only a component that leaves gets `dispose` with `Data::Erase`; the old object of a switch gets
  `Data::Keep`. An accepted update is complete when the exchange is done. (Both choices.md.)
- The order is 6b, 6c, 8 (choices.md, "The order in the controller after the switch"). Use the words of [6b].
- A new object that waits for an absent resource or an unmet need is built beside when that is there, and the
  old one runs on (rules 33, 43, 50) [S6].

## Not in this step
An open change, a kept object and a put-back (steps 8, 9). A logged graph: both new calls refuse it. A
resource that leaves or is replaced under its name. Any change of a model or a rule.

## Tests
`lib/tests/management/active_and_staged.rs`:
- `u6_a_change_of_the_inputs_is_built_beside` takes the place of
  `u6_a_change_of_the_inputs_disposes_first_and_builds_again`: records pass while the build waits (rule 43).
- `u6_other_ports_are_built_beside`; also for a transform, a buffer size and the way to start (rule 43).
- `u6_a_build_with_other_inputs_that_fails_leaves_the_old_object_running`: the old inputs still flow (rule 50,
  `oldObjectStaysWhenNewCannotBeBuilt`).
- `u6_a_plan_that_the_flow_refuses_stops_nothing` (rule 50).
- `u6_an_object_that_needs_an_index_for_the_first_time_is_built_beside` (rules 36, 40).
- `u6_the_stores_of_two_plans_are_never_open_together` (rule 40).
- `u6_b7_a_reader_keeps_its_object_when_its_sender_gets_another_transform`: it loads twice.
- `u6_a_newer_definition_with_the_first_inputs_leaves_the_old_object_running` (rule 43).
- `u6_k2_a_new_reader_of_a_new_port_runs_after_the_switch` (K2, T2).
- `u6_p6_a_resource_that_is_replaced_disposes_first`: the path that stays.
`graph-runner/tests/runner/changes.rs`, each also replayed on the flow core as the tests there are:
- `uf2_g6_a_new_object_comes_with_another_plan_and_other_inputs`: it loads from the new senders only.
- `b7_g6_a_running_reader_restarts_when_its_sender_gets_another_plan`: same object, no call for the reader.
- `uf1_a_prepared_plan_takes_no_part`: prepared and dropped, and the flow is as before.
- `uf2_a_refused_exchange_changes_nothing`: transforms, sizes, inputs, work that goes on, a logged graph.
- `uf3_a_side_from_before_the_exchange_is_good_after_it`; `g3_c9_the_switch_stays_and_the_epoch_grows`.
- `c10_the_notices_follow_the_new_ports`; `g10_a_new_input_without_an_object_is_waited_for` [G10].
Keep `k2_*`, `b6_k2_*`, `c2_g6_*`, `g6_k2_*` of `running_changes.rs` and
`g6_other_transforms_make_the_component_begin_again` of `port_transforms.rs`. A changed count of a READER's
objects is open point 3.

## Open points for main
1. **Who changes a definition in place: `graph-flow/` or the runner?** The scope names only `graph-runner/`.
   (a) One new operation of `GraphFlow`, near `World::moved` in `graph-flow/src/world.rs`: no model has the
   action. (b) The runner joins existing reports, as `sender_is_back` does. But the flow refuses that for a
   reader that runs, so `email` would be reported as stopped although it runs.
2. **choices.md, stage 7 step 12:** a plan that changes the flow of a component that has run "is refused, in
   both kinds of graph". This step needs it in a memory graph. Is the sentence about `replan` only?
3. **Do the readers of a component with other ports keep their object?** Today: a new one (`other_set`). H2,
   P4 and B7: they stay. choices.md item 13 is only on a reader's own inputs. The draft follows H2.
4. **A reader whose OUT port goes with the new plan.** P7 and T2: it is Blocked. Open: does it stop with a
   drain before the switch, as P5 has it for a sender that leaves, and does it keep its data until the port is
   back? `DataFlow::comes_back` asks for the same ports today.
5. **What a host sees during the build**: is the connection `returns` -> `big-orders` "not made yet", or as
   the old object has it? Rule 38 says that a host sees one component; no rule names the connections.
6. **A removed sender that the old object still reads.** (a) It leaves before the commit, as today, and
   `big-orders` runs on with less. (b) It leaves after the switch. No model has a change of connections here.
7. **Step 8 needs the old plan and inputs** for a put-back. Kept from here on, or added by step 8?
8. **Survey, scope and code differ.** The scope puts connections and "a buffer size of its sender" under
   `update_plan::ports_change`. In the code that is only the component's own ports and settings. Connections
   are `other_set` in `rec/preview.rs`, and a sender's buffer reaches the reader through `other_ports`.
