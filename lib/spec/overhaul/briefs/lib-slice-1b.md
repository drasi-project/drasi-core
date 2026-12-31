# Slice 1b of the wiring: the runner in DrasiLib's graph, and the first data

Slice 1a is done: a host registers a component type of the contract (`with_component::<C>()`), the slot holds its
object (`NodeObject::Component`), and the controller calls its six hooks. No data flows: the side that a
component gets is a stand-in marked `// STILL GRAPH: goes in slice 1b`, and a Running component does nothing.
This slice puts `drasi-graph-runner` into the graph and makes data flow. It ends at milestone 1.

## Milestone 1 (new tests in `lib/tests/management/new_data_path.rs`, through DrasiLib's public API only)

```rust
let core = DrasiLib::builder()
    .with_id(scripts.instance().as_str())
    .with_component::<ScriptedSource>().with_component::<ScriptedModel>().with_component::<ScriptedReaction>()
    .with_definition_yaml(DEFINITION)          // orders -> big-orders -> email, each `bootstrap: none`
    .build().await?;
core.start().await?;
scripts.script("orders").push("out", Change::insert(Node::new("Order", "1"))).await?;
scripts.script("email").wait_records(1).await;  // email got it, through big-orders
core.stop().await?;                             // drains: orders, then big-orders, then email
core.shutdown().await.result?;
```

Tests (name each after its rule where one fits, so that `rule_tests.py` counts it):
1. The milestone: one order arrives at `email`; `stop()` is Ok and the last hook of each is `stop`; `shutdown()` is Ok.
2. 1,000 orders arrive at `email` in the order sent, none lost, none doubled (also on a current-thread runtime).
3. A stop with drain delivers what was accepted: `orders` pushes 50, `stop()` is called at once, `email` has all 50
   when `stop()` returns.
4. `stop()`, then `start()` again: the same objects (no second `initialize`), and an order pushed after the second
   start arrives. What `big-orders` kept in its state is still there.
5. `email` fails at a record (scripted): `email` is Failed with the cause in what needs fixing, `orders` and
   `big-orders` stay Running, nothing hangs, `stop()` and `shutdown()` return. (The full failure rules are slice 2;
   here only: no hang, no lost object, no other component changed.)
6. `shutdown()` with no `stop()` before it returns Ok and every object got its `stop` and `dispose` hooks.
7. A definition whose reader asks for starting data (no `bootstrap: none`) is refused with a clear error that says
   that starting data comes with a later step (slice 4 does the three ways to start). Say so in the report.
8. A connection between a component of the new form and one of an old form is refused with a clear error
   ("`x` is not on the new data path yet"), never silent.
9. The conformance record of this module (`DRASI_LIFECYCLE_TRANSITIONS`, `python3 lib/spec/conformance.py`): every
   state change is in the model's table.

## How it is built (decided: `choices.md` 27, 29, 30; the study `.overhaul/surveys/controller-wiring.md` sections 3, 4, 7)

- READ FIRST the crate documentation of `graph-runner/src/lib.rs`: "Who has the object", "What the controller must
  do" (the calls in order for add, start, a failure, a start by a person, stop all with a drain, a shutdown that
  keeps the data, a removal) and the table "Each call, its refusals and its events". The study was written before
  the runner's last changes; where they differ, the crate's documentation is right. What changed since the study:
  `built(&id, object, keeps_data)` takes the object and returns a `BuiltObject`, the holder that only `runs` takes
  and that gives the hooks (`built.hooks()`); `runs(built, StartedBy::{Person, Graph})`; `WorkEnded { object:
  Returned::{Whole, Damaged}, ended_by }`; after `Failed` the runner has already stopped the flow; the usual
  mistakes have names (`NotBuilt`, `NotAtRest`, ...); `Runner::close().await` ends a graph and keeps its data;
  `graph_side::build(..)` makes the `Build`.
- ONE new file calls the runner: `lib/src/graph/engine/controller/data_flow.rs` (`DataFlow`). `Graph` gets one
  field for it. Nothing else in `lib/src` names a type of the runner except the slot's holder.
- The slot holds the runner's `BuiltObject` once `built` was called, and is empty while the runner has it. Slice 1a
  kept the slot's object in one small type or function for this.
- Added: `add` with the `ComponentPlan` and `connect` for every edge whose two ends are in the graph, after the
  commit of the definition and before the first build. The plan: ports from `ComponentType::ports(&settings)`;
  `Start::Empty` (or its name); the defaults for buffers and the join's window; the switch on; the runner's state
  in memory; no index store. A connection that the runner would refuse (a cycle, a second sender on one IN port)
  must be refused when the definition is checked, not after its commit.
- Built: `graph_side` before the build (it replaces the stand-in, which is deleted with its mark), `built(false)`
  when `initialize` returned.
- Running: the operation `Process` of a component of the new form is the loop of the study's section 3: `runs`,
  then wait for the stop request or the mailbox; `Failed` keeps the first failure and goes on until `WorkEnded`;
  `RunReturned` changes nothing (a DrasiLib runs until it is stopped: nothing of the new form ends by itself);
  `WorkEnded` puts the object back.
- The runner's events: ONE small task for each graph reads them and puts each in the mailbox of its component,
  which belongs to the component in `DataFlow`, not to the operation's future. No controller loop gets a new arm.
- The object is never lost: `data_flow::recover(slot, mode)` is the first act of every later operation that needs
  the object (Stop, Dispose); if the runner has the object it calls `stops`, waits for `WorkEnded` within the
  operation's own deadline, and puts it back. A damaged object goes the way the controller already has for a
  damaged slot.
- Stop with drain: the order of today stays (a reader is asked only when each producer has ended): `stops(Drain)`,
  `WorkEnded`, hook `stop`, `rests`. Shutdown: after the stops, `Runner::close`. Never `leaves` at a shutdown.
- The model is the rule (`component_state.qnt`, `graph_flow.qnt`, rules P and G): no state and no order of hooks
  changes. No model, rules page, `choices.md` or `lifecycle_differences.tsv` is changed. If the model has no
  answer for something that this slice meets, stop that part and report it.

## Not in this slice
Changes of a running graph (slice 3), the three ways to start and the settings of the flow (4), stores, secrets and
identity (5), the full failure rules D1 to D3 (2), the removal of the old forms (8 to 10). Leave the old data path
as it is (it carries no data since step 5.0a).

## Files
Yours: `lib/Cargo.toml` (dependency `drasi-graph-runner`), new `lib/src/graph/engine/controller/data_flow.rs`,
`lib/src/graph/engine.rs`, `controller/{deploy, launch, completion, compatibility, shutdown}.rs` and the few
places that need the slot's new holder, `lib/src/graph/engine/node.rs`, `lib/src/graph/component_type.rs`,
`lib/tests/management/new_data_path.rs`, `lib/AGENTS.md` and the root `AGENTS.md` where a line becomes untrue
(the root file says of `graph-runner/` and `graph-flow/` that DrasiLib does not use them yet).
Not yours: `components/`, `graph-runner/`, `graph-flow/`, `core/`, `lib/spec/`, human documents. A fault of the
runner or of the contract that you find: the smallest example in your report (or a message to `main` if it blocks
you); do not work around it in the controller.

## What slice 1a left for you (its report; check each place, the lines may have moved)
- The side: `ConstructionBindings.graph_side` and `ConstructionContext.graph_side`. It is filled near the top of
  `launch_guarded` in `controller/launch.rs` (the line marked `STILL GRAPH: goes in slice 1b, which takes the side
  of the runner here`), before the operation's future is made. `StillSide` and `still_side()` in
  `graph/component_type.rs` go, with their marks.
- Create: the `Create` arm of `launch.rs` calls `factory.create(context)`, which calls `graph_side::build(..)`.
- The object: stored only in `HeldObject` (`engine/node.rs`), so the runner's holder changes that one type. A hook
  called while it is empty fails with "the runner of the graph has the object".
- The work of a Running component starts and stops around `run_node(..)` in the `Process` arm of `launch.rs`,
  which now only waits for cancellation.
- The variant `NodeObject::Component` also has a `role`. Objects of the contract have no declaration of their own,
  so the check after `create` skips them.
- Not yours, known: a change of a setting of `orders` is refused by today's planner guard for a component with a
  continuous model downstream (slice 3); the stop after a failed start passes `Drain` (slice 2); `${secret:..}` and
  `${env:..}` references, `ports.inputs()` and declared needs are refused at `build()` (slices 4 and 5).
- 17 tests of slice 1a are in `lib/tests/management/new_data_path.rs`; they stay green, or are corrected where
  they pinned "a Running component does nothing" (list each).
- Times on this machine: the full tests of `drasi-lib` take about 320 s of wall time, clippy about 120 s, the doc
  tests about 245 s. The first launch of a newly linked test program can wait a minute or more (a scanner of the
  operating system): that is known; report it once with the numbers, do not chase it.
