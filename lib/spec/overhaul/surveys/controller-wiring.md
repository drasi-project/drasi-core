# Wiring DrasiLib's controller to the new data path

A working plan, 2026-12-30. By reading only: no build, no test, no model run.

Short names for paths, all below `drasi-core/`: `eng/` = `lib/src/graph/engine/`; `ctl/` = `eng/controller/`; `rec/` = `ctl/reconcile/`; `contract/` = `components/contracts/src/contract/`; `runner/` = `graph-runner/src/`. Models are in `lib/spec/`.
"After the repairs" = as `.overhaul/briefs/runner-repairs.md` says the runner will be. I took its calls in that form; that code was not there to check.
Line numbers are of the working tree of today. Sizes with "~" are my estimates; sizes without are counted (`wc -l`, with inline tests).

Running example: `orders` (source), `big-orders` (continuous model), `email` (reaction), `audit` (a second reader of `orders`), `left` and `right` read by `joined`.

## 1. The first milestone

A host uses only the public API of `drasi-lib`. It registers three scripted component types, applies a definition with `orders`, `big-orders` and `email`, and starts. The script of `orders` pushes one order. The script of `email` receives it. `core.stop()` drains and returns Ok, and the last hook of each component is `stop`. `core.shutdown()` returns Ok.

```rust
// new file lib/tests/management/new_data_path.rs (a sketch, not compiled)
let scripts = Scripts::new();
let core = DrasiLib::builder()
    .with_id(scripts.instance().as_str())      // a script is found by instance id and component name
    .with_component::<ScriptedSource>()        // new
    .with_component::<ScriptedModel>()
    .with_component::<ScriptedReaction>()
    .with_definition_yaml(DEFINITION)
    .build().await?;
core.start().await?;                           // then wait until all three are Running
scripts.script("orders").push("out", Change::insert(Node::new("Order", "1"))).await?;
scripts.script("email").wait_records(1).await;
core.stop().await?;                            // drains: orders, then big-orders, then email
core.shutdown().await.result?;
```

```yaml
version: 1
sources:          { orders:     { kind: test.source/scripted } }
continuousModels: { big-orders: { kind: test.continuous-model/scripted, bootstrap: none, inputs: [orders] } }
reactions:        { email:      { kind: test.reaction/scripted, bootstrap: none, inputs: [big-orders] } }
```

This is the definition language of today (`lib/tests/management/drasilib_unit.rs:47` builds the same shape). `bootstrap: none` is written because the default is `inputs` (`lib/src/definition/compile/inputs.rs:454`), and slice 1 starts every reader empty (section 6.2).

What must exist, and does not:

| Missing | Where |
|---|---|
| `drasi-lib` depends on the contract and the runner | `lib/Cargo.toml`: feature `component-contract` on `drasi-contracts` (today only `schema`), `drasi-graph-runner`, and `drasi-scripted-components` as dev-dependency. The workspace has all three (`Cargo.toml:157, 158, 196`) |
| A way to register a type | `DrasiLibBuilder::with_component::<C>()`. Today the only door is `with_component_factories` (`lib/src/builder.rs:532`), which takes the old `ComponentFactory` |
| A factory made from a `ComponentType` | New (section 2). The compiler finds kinds in `FactoryRegistry` (`definition/compile.rs:1531 find_kind`), so the type must be there |
| An object of the contract in a slot | `eng/node.rs:19 NodeObject` |
| A runner in the graph | `lib/src/graph/engine.rs:143 struct Graph` |
| The runner's calls | Section 3 |

## 2. The object question

**Today.** A slot holds an `Instance` (`ctl/instance.rs:47`) whose field `component` is a `NodeObject` (`eng/node.rs:19`): one variant for each old role trait, and two for a component that is not built. `node.rs` is the only place that matches on the variants (about 27 matches in 366 lines). An object comes from `ComponentFactory::create` (`ctl/launch.rs:597`).

**What the runner needs.** The bare `ComponentObject`, by value, while work runs. The slot must then say "the runner has it", and still answer `descriptor()` and `role()`.

| Choice | Lines | Risk |
|---|---|---|
| A. The old traits go at once, with all their users | About 110 calls of `ComponentFactory` in 36 files, 8 built-in factories, the application components, the query fixture, and most of 34,852 lines of tests under `lib/src/graph`, in one step | High. Nothing compiles for many days, and nothing proves a part |
| **B. One new variant that holds the contract's object directly** | +150 in `node.rs`, +300 for the factory from a type, then -5 variants | Low. The old path stays still beside it, and each later slice compiles |
| C. An object that implements the old trait around a `ComponentObject` | +300 | It is an adapter. And it does not work: `Runner::runs` takes the object by value, and a trait object behind `&mut self` cannot give it |

**Recommended: B.**

```rust
enum NodeObject {
    /// `object` is `None` while the runner has it.
    Component { descriptor: ComponentDescriptor, object: Option<ComponentObject> },
    // Source, ContinuousModel, Reaction, Service, BootstrapProvider: go in slice 8
    // Deferred, Unresolved: stay
}
```

Two things in B are for a time only, and neither lets an old plugin run on the new path:

| Temporary thing | What it is | Goes in |
|---|---|---|
| The five old variants | Still used by the built-in components until they are written on the contract | Slice 8 |
| `ComponentTypeFactory`: `impl ComponentFactory` over a `ComponentType` | The compiler, the planner and the registry ask factories. This gives them the new types with no change | Slice 9, when the registry holds `ComponentType` |

What `ComponentTypeFactory` must fill (today's example with all of it is `ScriptedFactory`, `lib/tests/support/scripted.rs:783`):

| `ComponentFactory` (`eng/specification.rs:916`) | From `ComponentType` (`contract/object.rs:212`) |
|---|---|
| `descriptor`: implementation, role, version | `kind()`; version `"1"` |
| `descriptor.configuration`: `ConfigurationSchema` | From `settings_schema()`. No converter exists in `lib/src`. A field with structure becomes a field with a constraint: the shape is at `components/host-sdk/src/plugins/factory.rs:29`, over another input type |
| `configuration_json_schema` | `settings_schema()` as it is |
| `specification_from_config`, `primary_ports` | `ports(&settings)`: a `PortDescriptor` for each IN and OUT port |
| `declare` | `InstanceDeclaration::undeclared()` with the claim `StartingState` on each OUT port that gives state, or the compiler says that a reader cannot start from it (`definition/compile/inputs.rs:211 gives_starting_state`) |
| `create` | `build(&settings, &Build)`, then `NodeObject::Component` |

**Mixed graphs.** Between slices 1 and 8 a graph can hold both forms. The old path carries no data. A connection between the two forms must be an error at the connect ("`x` is not on the new data path yet"), never a connection that is silent.

## 3. Every state change that touches the flow

Rule for all rows: only one new file calls the runner. I name it `ctl/data_flow.rs` (`eng/flow.rs` exists and is old). `Graph` gets a field `data: DataFlow`, made on first use in `open_run` (`engine.rs:465`), because a tokio `Handle` is there. It is kept from run to run, because objects and positions are.

"Before" and "after" are relative to the publication of the state in `graph.observed`. Column "Model" names the action of `component_state.qnt` (cs) and what `graph_flow.qnt` (gf) does in `follow`.

| State change | Place today | Runner call | Order | Waits for | Model |
|---|---|---|---|---|---|
| Added | `ctl/deploy.rs:22 deploy`, before its loop; `rec/commit.rs:126 commit_desired` | `add`, then `connect` for each edge with both ends | After the commit of the snapshot, before any `Create` is launched | nothing | cs `requestAdd` 850. No gf action: the connections of the model are fixed |
| Built | `ctl/launch.rs:597` `create`, `:664` `initialize`; `ctl/completion.rs:189` | `graph_side` before `create`; `built(id, false)` when `initialize` returned | Before Created is published | nothing | cs `creationReturns` 688; gf `objectEvent` "new" |
| Build failed | `ctl/completion.rs:229`, clean-up 272 | none for a new component; for an exchange, see "replaced" | - | - | cs `creationCleanupReturns` 710 |
| Blocked | `ctl/completion.rs:189-201` | none: the switch acts only on a Running component | - | - | cs 688, no gf event |
| Started | `ctl/launch.rs:823` hook `start`; `ctl/completion.rs:286-344` publishes Running and launches `Process` | `runs(id, object, who)`, as the first act of `Process` | After Running is published | nothing | cs `startReturns` 736; gf `flowEvent` "start" |
| Running | `Process`, `ctl/launch.rs:929-1051`; today `run_node` 992 | none. The operation waits for `quiesce` or an event | - | `Failed`, `WorkEnded` | gf `dataStep` 316 |
| Pause asked | `ctl/drain.rs:71 pause_for_drain`, publishes Quiescing 96, sets `quiesce` 83 | `pauses(id)` in `Process`, when `quiesce` is set and `pause_component` is true | After Quiescing | `WorkEnded`, then hook `pause` (`launch.rs:1045`) | cs `requestPause` 1003; gf "stop" |
| Paused | `ctl/completion.rs:345-376` | none | - | - | cs `pauseReturns` 772 |
| Resumed | `rec/waits.rs:368 resume`, `ctl/start.rs:268`; hook `resume` at `launch.rs:937` | `runs(id, object, the graph)` after the hook | After Running, which is published before the hook. The model does the same | nothing | cs `requestResume` 1026; gf "start" |
| Stop asked, drain | `ctl/drain.rs:20 begin_drain`, `:232 advance_drains` | `stops(id, Drain)` in `Process`, when `quiesce` is set and `pause_component` is false | After Stopping (today it publishes Quiescing: see D1) | `WorkEnded`: the drain is over | cs `requestStop` 918; gf "drain", then `stopReturnsAfterTheDrain` 284 |
| Stop asked, abort | `ctl/stop.rs:168 begin_force_cancel`; `launch.rs:1058` | `stops(id, Abort)` | After Stopping | `WorkEnded`, then hook `stop(Abort)` | gf "stop" |
| Stopped | hook at `launch.rs:1069`; `ctl/completion.rs:402-466` | `rests(id)` | Before Stopped is published | - | cs `stopReturns` 790 |
| Failed | event; `ctl/completion.rs:513 fail_operation` | none needed after the repairs: the runner has already stopped the flow. `rests` after the hook `stop(Abort)` | The flow first, then the state Stopping | `WorkEnded` | cs `fails` 757; gf `failsForItsError` 253 |
| Lost its place | the same event, `Failure::LostItsPlace` | the same. A new start by a person: `runs(.., a person)` ends the error | - | - | gf `errorEvent` 214, `startedAgain` |
| Replaced, data kept | `rec/waits.rs:448 stop_instance`; `rec/commit.rs:406`; `rec/realize.rs:126` | after `dispose(Keep)`: nothing. When the new object is ready: `built(id, true)`. If its build fails: `object_gone` | Before Created | - | `unit_flow.qnt` UF2 |
| Replaced, data lost | the same, `dispose(Erase)` | `built(id, false)` | Before Created | - | gf "new" (`begunAgain` 233) |
| Inputs changed | the same, plus the edges in `commit_desired` | `object_gone`, `disconnect` and `connect`, then `built(id, false)` | - | - | No model: `choices.md` 13 |
| Removed | `rec/execute.rs:270-300`, `stop_instance`, `rec/commit.rs:126` | `leaves(id)` after `dispose`; at the commit `disconnect` of its connections, then `remove(id)` | Before the entry goes from `observed` | - | cs `requestRemove` 1066, `disposeReturns` 823; gf "gone" (`released` 227) |
| Disposed, stays in the graph | `launch.rs:1115-1133`; `ctl/shutdown.rs:63 cleanup` | `object_gone(id)` | After the hook | - | gf "gone" |
| Switch | no call today; the page has `core.set_flow` | `command(id, ..)` | - | - | gf `command` 323 |

**The operation `Process` becomes** (it stays a future in `operations.futures`, so its result still goes through `Operations::complete`):

```text
hook resume, if it was paused                       as today, launch.rs:933-944
take the object out of the NodeObject               the slot says "the runner has it"
runs(id, object, who)                               NotStarted gives the object back: put it back, return Err
loop: quiesce set, for a pause   -> pauses(id)
      quiesce set, for a stop    -> stops(id, Drain)
      mailbox: Failed(f)         -> keep the first f, go on until WorkEnded
      mailbox: RunReturned       -> record it, go on: the component stays Running (choices.md 8)
      mailbox: SettingsChanged   -> answer the update that waits
      mailbox: WorkEnded(object) -> put it back; leave the loop
hook pause, if it was a pause                       as today, launch.rs:1039-1049
return Err(f) if there was one, else Ok
```

**Four differences between today's controller and the models that this work meets**

| | Today | Model | What to do |
|---|---|---|---|
| D1 | During the drain of a stop the state is Quiescing, then Quiesced, then Stopping | Stopping from the request on (cs 918; `choices.md` 11) | `pause_for_drain` publishes Stopping when the reply is `DrainReply::Stop`. Slice 2 |
| D2 | The hook gets `Abort` only for a damaged slot (`launch.rs:1058`) | `Abort` after every failure (cs 757) | Slice 2: Abort when the cause of the stop is a failure or a force |
| D3 | `ctl/stop.rs:401 propagate` changes other components after a failure | The state of a producer changes no other component (P4) | Keep only the part for the component's own stop. Slice 2 |
| D4 | `rec/commit.rs:35 unbind_retiring` cuts the connections before the stop | G5: positions go when the object goes | It goes. Slice 3 |

**The order of a stop with drain stays.** A drain processes only what was sent before it was asked for (`mcg.qnt`, the drain). If all three were asked at one moment, `email` would end without what `big-orders` still makes of order 7. `advance_drains` (`ctl/drain.rs:397-414`) already asks a reader only when each selected producer has ended. Keep that. (`data-path-seam.md`, row 20, says that this order can go. I do not agree, for this reason.)

## 4. The runner's events

**No one loop can take them.** `controller::run` (`ctl/event_loop.rs:19`, select at 117) is the main loop. But nine other places take completions while `run` waits for them:

| Loop | Place |
|---|---|
| first build | `ctl/deploy.rs:119` |
| change: abort of a build; settle | `rec/execute.rs:195, 724` |
| change: build of one component | `rec/realize.rs:186` |
| change: waits | `rec/waits.rs:64, 112, 358, 555` |
| end of a run | `ctl/shutdown.rs:278` |

So a channel that only `run` selects on would starve during a change, and a change that waits for the stop of `big-orders` would wait for ever.

**Recommended:** one small task for each graph (in `data_flow.rs`) takes the runner's `UnboundedReceiver<Event>` and puts each event in the mailbox of its component. The operation of that component reads the mailbox. A failure then arrives as the result of `Process` in `operations.futures`, and all these loops already take that. No loop gets a new arm.

| Event (`runner/event.rs:13`) | Taken by | What is done | Function that does it today |
|---|---|---|---|
| `Failed { failure }` | `Process` | It waits for `WorkEnded`, then returns the error. `is_retryable()` gives the `FailureDisposition`; `Panicked`, `LostItsPlace` and `Runner` are terminal | `Operations::complete` `ctl/completion.rs:23`, then `fail_operation` 513, then `stop.rs:349 advance_stop`; `eng/controller/observations.rs:354 failure` makes the record |
| `WorkEnded { object }` | `Process`, or the operation that recovers the object (below) | Puts the object back in the slot. A damaged object: `InstanceSlot::damage`, so nothing runs it again | `run_node` returned, `launch.rs:1033` |
| `RunReturned { how }` | `Process` | Nothing in the state. The value is kept for the status | `completion.rs:378-400` ends the component as "exhausted": goes |
| `SettingsChanged { answer }` | `Process` | `Taken`: the update is applied. `Refused(e)`: it fails and the component runs on. `WorkEnded`: apply it to the object that came back | `launch.rs:20 apply_component_update` |

**The object must never be lost.** `Process` can be aborted while the runner has the object: `ctl/stop.rs:310` (a stop reply), `begin_force_cancel` `stop.rs:168`, and `graph.tasks.cancel()` in `ctl/shutdown.rs:68` and 281. The future is dropped, and the object is still with the runner. Three rules:

1. The mailbox belongs to the component in `DataFlow`, not to the future. So an event that comes later is kept.
2. `data_flow::recover(slot, mode)` is the first act of every later operation that needs the object (Stop, Dispose, an update on the object). If the slot says "the runner has it", it calls `stops(id, mode)`, waits for `WorkEnded` with the operation's own deadline, and puts the object back.
3. If the deadline passes, the operation fails with `StopTimeout`, as today (`launch.rs:1147`). The slot still says "the runner has it", and the next try waits again.

## 5. The hooks

| Contract (`AnyComponent`, `contract/object.rs`) | Today, and who builds its argument | What changes |
|---|---|---|
| `initialize()` | `initialize(&InitializeContext)`, `launch.rs:664-671`, from `HookScopes::scope` | No argument. The deadline stays outside: `timeout_at(construction_deadline)` |
| `start()` | `start(&StartContext)`, `launch.rs:817-827`; seven fields for the old data path | No argument. `activation_timeout` stays outside |
| `pause()`, `resume()` | `launch.rs:1042-1048`, `934-940` | No argument. The timeouts stay outside |
| `stop(StopMode)` | `stop(&StopContext)` with a mode, `launch.rs:1058-1069` | The mode as it is; see D2 |
| `dispose(Data::{Keep, Erase})` | `dispose(&DisposeContext)` with reason, intent and attempts, `launch.rs:1115-1123`, from `Retirement` (`ctl/states.rs`) | `StateIntent::Preserve` is `Keep`, `Erase` is `Erase`. The reason and the attempts stay inside the graph (`choices.md` 16) |
| `settings_changed(&self, Value)` | `apply(&ApplyContext, ..)`, `launch.rs:20-94`, after a pause (575-591) | No pause. Running: `runner.settings_changed`, then the event. Not running: the hook directly on the object |

**Cancellation.** Today a hook gets a token in its scope. In the contract a hook that is too slow is dropped at its deadline. `HookScopes` (`ctl/states.rs`) goes when the old traits go.

**What a change loses.** Today three parts work together: `eng/update_plan.rs:88 plan_for_change` (fingerprints first), `InstanceSlot::assess_update` (`ctl/instance.rs:84`, the live object or its assessor), and again just before the change (`launch.rs:41-62`). In the contract one call answers, with no object: `ComponentType::loss_of(&Planned)` (`contract/object.rs:290`).

| `Loss` | Plan of today (`eng/update_plan.rs`) |
|---|---|
| `None` | `InPlace`, `Preserve` |
| `Object` | `Recreate`, `Preserve` |
| `Data` | `Recreate`, `Reset`, and the old object gets `dispose(Erase)` |

`Planned` needs `instance_id`, `name`, `old`, `new`, `inputs_changed` and `transforms_changed`. The first three and `new` are in `management/runtime/update_planning.rs:1150-1215`. `inputs_changed` must be made there from the edges of the two snapshots. Transforms do not exist in `lib/src` yet: an empty list until step 5.4.
So these go, with the old traits: `LiveAssessor`, `ComponentManagement`, `Assessment`, `UpdateBoundary`, `Fingerprints`, `ApplyContext`.

## 6. What the graph gives a component

### 6.1 `Build::new(component_id, instance_id, name, identity, graph_side)` (`contract/build.rs`)

| Part | In `lib/src` today | Missing |
|---|---|---|
| component id, name | `ConstructionContext` (`eng/specification.rs:1271`), filled at `launch.rs:510-540` | nothing |
| instance id | `Graph::execution_scope` (`engine.rs:182`, set by `set_execution_scope` 278); `context.instance_id` | A test that it is the id given with `with_id`. `eng/builder.rs:807` sets the graph id first |
| settings | `ConstructionContext::resolve` (`specification.rs:1474`) gives the values with secrets put in | nothing |
| secrets | in the settings, as values. The contract has no other access | A `Need::SecretStore` that no one can use: see question 6 |
| identity | the dependency slot `identity` of the specification | Only the name can be given (`Identity { name }`). The credentials come with the SDK step |
| `GraphSide` | nothing | `runner.graph_side(id)`. `create` runs in a spawned future, so take the side before the spawn and carry it in a new field of `ConstructionContext` |

### 6.2 `ComponentPlan` (`runner/plan.rs:56`), given at `add`

| Field | From | Missing |
|---|---|---|
| `ports` | `ComponentType::ports(&settings)` | **`add` comes before the settings are resolved.** `ports` parses the settings, and a secret is then a reference and not a string. See question 3 |
| `start` | Entry `bootstrap` of a component. After the compiler only the `StateTransfer` of each edge and the bootstrap edge are left (`definition/compile/inputs.rs:727`, `:1559 bootstrap_provider`) | Slice 1: `Start::Empty` for all, and an edge that asks for starting state is refused with a clear error. Slice 4: all three |
| `buffers`, `join_window` | `inputMerge` and the pipe settings of today do not fit | The defaults until slice 4, then `ports.<out>.buffer` and `joinWindowMs` |
| `switched_on` | no such state today | `true` until slice 4 |
| `state` | nothing | `MemoryState` of the runner. **No `StateStore` of the runner on disk exists**: only a memory graph works until Stage 7 |
| `index` | `drasi_core::graph::StateStore::create_indexes` (`core/src/graph/indexes.rs:239`) gives an `IndexBundle` whose `IndexSet` has the four indexes and `session_control` | The glue: ~80 lines. Not before slice 5; no scripted component needs it |

`Need::{StateStore, IndexStore, Identity, SecretStore}` become `dependencies` of the factory's descriptor, so that a component that lacks one waits (`ctl/dependencies.rs:56 creation_dependencies`).

## 7. Connections

**From the text to the runner.** `inputs: [orders]` is resolved in `definition/compile/inputs.rs:411 inputs`, which makes a `DesiredRelationship { definition, policy, pipe }` (`eng/topology.rs:91`). It becomes an `EdgeSnapshot`, and then:

| Today | New |
|---|---|
| `ctl/deploy.rs:187` check, `:211` `construct_pipe`, `:214` `install_pipe`, after all builds | `connect(&Input { reader, in_port, sender, out_port })` for every edge, before the first build |
| `rec/realize.rs:425, 441, 452`: the same for a change | `connect` in `commit_desired`, for each edge whose two ends are in the graph |
| `ctl/dependencies.rs:440 bind_ready_dependencies`: a later bind, as a change of its own | Goes. There is no bind that waits for an object |
| `ctl/wiring.rs` (123 lines), `PipeGuard`, a parameter in 14 files | Goes |
| `BindingState::Bound` when the pipe is in | `Bound` when `connect` returned Ok |

`Edge.definition` has all that `Input` needs: its `from` and `to` are a component and a port.

**What replaces what.** The buffer of an OUT port in the runner replaces the pipe. The place of each reader replaces `eng/position_binding.rs`, `input_progress.rs` and `port_progress.rs`. The event replaces `eng/edge_delivery.rs`. Nothing replaces the claims, the relays and the format of a connection. All of `graph/pipe/` goes (13,463 lines); nothing in it is of use to the new path.

**The check** (`graph_topology.qnt`, K2 lines 25-29, K3 line 30): the name and the kind of the port only.

| Check | Made from |
|---|---|
| The sender has this OUT port | `Ports::out_ports()` |
| The reader has this IN port, and has each input that it names | `Ports::in_ports_for(names)`: the error begins with the place `inputs.<name>` or `ports.<name>` |
| It is not a port for notices | `Ports::notice_ports()`, which `in_ports_for` already looks at |
| The role may have these ports | `ComponentType::ports`, by `Ports::check` |
| No cycle, no second sender on one IN port, no second connection from one OUT port to one reader | the runner refuses them at `connect` |

`ctl/compatibility.rs:72 check_edge_compatibility` has an empty body today and gets the first two. A connection that does not fit is a wait with a finding (T2), not an error of the change: `record_incompatible_edge` in the same file already records that. The last row must be checked when the definition is planned (`rec/validate.rs:19 validate_definition`), or a refused `connect` fails a change that is already committed.

**Ports from the definition.** A component that uses `ports.inputs()` (a query, a `joined`) has one IN port for each input. `specification_from_config` does not see the inputs. Slice 1 does not need it (the scripted types name their ports). Slice 4 gives the names to `ComponentTypeFactory`.

## 8. What goes

### 8.1 The marks (`grep "STILL GRAPH"`: 24)

| Mark | Goes in slice | Remark |
|---|---|---|
| `ctl/wiring.rs:38, 98` | 3 | With the file. Slice 1 leaves it for old edges only |
| `ctl/launch.rs:746, 820, 896, 196` | 8 | They are in the parts for the old objects |
| `ctl/drain.rs:42, 415` | 2 | With the feedback branch (265-354) and the drain task (416-484): nothing makes either |
| `ctl/compatibility.rs:76` | 1 | It gets the check of section 7 |
| `rec/execute.rs:231`, `rec/prepare.rs:155, 454`, `rec/execute.rs:690` | 3 | Empty functions, with their calls |
| `eng/processing.rs:160` | 8 | `run_node` goes with the last old `Service` |
| `eng/flow.rs:82, 104, 253`, `eng/validation.rs:212, 246`, `eng/port_progress.rs:1127`, `eng/edge_delivery.rs:919`, `engine.rs:366, 382` | 8 | With their modules |
| `lib/src/lib.rs:17` | last | It allows dead code in the whole crate. Take it away for one module at a time when a slice cleans that module |

### 8.2 The modules

| Module | Lines | Still held by | Goes in |
|---|---:|---|---|
| `graph/pipe*` | 13,463 | 19 files outside it: `eng/topology.rs`, `eng/builder.rs`, `eng/flow.rs`, `ctl/states.rs`, `definition/compile/inputs.rs`, `application/reaction.rs`, `graph/output/`, ... | 10 |
| data modules of `eng/` (`edge_delivery`, `emissions`, `flow`, `input_progress`, `port_progress`, `position_binding`, `processing`, `reaction_batching`, `reaction_delivery`, `state_lane`, `recovery`, `retirement`) | 9,700 | each other, and `ctl/instance.rs`, `ctl/launch.rs`, `ctl/event_loop.rs`, `rec/preview.rs`, `rec/realize.rs`, `rec/waits.rs` | 8 |
| `graph/bootstrap*` | 5,946 | `Instance.bootstrap`, the old traits | 8 |
| `graph/continuous_models*` | 6,207 | `definition/compile/generated.rs`; plan step 5.5 decides on the middleware and transaction models | 8 |
| `graph/recovery*` | 3,178 | `engine.rs:365-430`, the compiler's `recovery.rs` | 8 |
| `graph/delivery*` | 2,872 | public only, for plugins | 8 |
| `graph/output/{bindings, state_transfer*, catalogue*}` | 3,572 | `rec/prepare.rs`, the compiler, `ConstructionContext` | 8, and `state_transfer` in 10 |
| `graph/component/{contract, hooks, factories}` | 925 | all old components | 8 |
| `graph/query*`, `graph/runtime/{query_assembly, graph_query}*` | 9,346 | The query of today. It can go only when the query component is on the contract (plan step 5.8) | after 5.8 |
| `application*` | 4,074 | hosts | rewritten in 6 |

First slice: nothing is deleted. It must not wait for a clean-up.
Total that goes: 45,863 lines without `query*`, `application*` and the parts of the controller; 55,209 with `query*`; and the tests that hold these modules.

### 8.3 Public items that a host would notice

All are re-exports in `lib/src/graph.rs`:

- the old role traits (`Source`, `ContinuousModel`, `Reaction`, `Service`, `BootstrapProvider`, `Component`) and the contexts of their hooks; the macro `passive_component_lifecycle!`
- `ComponentFactory`, `FactoryDescriptor`, `ConstructionContext`, `ConstructedComponent`, `DeclareContext`
- all pipe types (`BoundedPipe`, `QosChannel`, `RetainedPipe`, `SourceAdmission`, ...), all bootstrap relays, `DeliveryRunner` and its options
- the claims of `drasi_contracts` (`Claim`, `Capability`, `Fingerprints`, `check_edge`, ...), `ComponentRecovery`, `RecoveryRequirement`
- the builder: `with_component_factories`, `with_query_factory`, `with_provider_registry`, `with_application_component` and the rest of `call-sites.md` 3.3

A host gets `with_component`, `with_component_fn` and `with_plugins` for them.

## 9. The order of work

The first slice reaches milestone 1. It is one long day, or a day for two engineers (1a and 1b). "Leaves" = what does not work after it. Every slice ends with the tests of DrasiLib as a unit green, except those that it names.

| # | Slice | Files | + | - | Test that proves it | Leaves |
|---|---|---|---:|---:|---|---|
| 1a | **Register a type.** `with_component::<C>()` and `ComponentTypeFactory` | new `graph/component_type.rs`; `builder.rs`; `eng/specification.rs` (a field for the side); `lib/Cargo.toml` | 450 | 0 | `new_data_path.rs`: a definition with the three kinds is accepted, a wrong setting is refused with its place | no secret in the settings; no `ports.inputs()` |
| 1b | **Milestone 1.** The new variant, the runner in `Graph`, `add` and `connect` in `deploy`, `built`, `Process` on the runner, the mailbox task, stop with drain, `rests`, `recover` with Abort | `eng/node.rs`; new `ctl/data_flow.rs`; `engine.rs`; `ctl/{deploy, launch, completion, compatibility}.rs` | 750 | 50 | the test of section 1 | changes of a running graph; starting data; a clean shutdown without a stop before it |
| 2 | **Failures and ends.** D1, D2, D3; who asks for a start; damaged objects; `shutdown` drains in data order before `cleanup` cancels | `ctl/{launch, completion, drain, stop, start, handle_requests, shutdown}.rs` | 450 | 900 | `big-orders` fails at order 7: it is Failed, `orders` and `audit` run on; a start by a person works again. A forced stop gives each object back. `shutdown()` alone delivers what was pushed | changes |
| 3 | **Changes.** `add`, `connect`, `leaves`, `remove` in the commit; exchange by `Loss`; settings on a running object; D4; late binds go | `rec/{commit, execute, realize, prepare, preview, waits}.rs`, `ctl/{dependencies, wiring}.rs`, `eng/update_plan.rs`, `management/runtime/update_planning.rs` | 700 | 1,300 | `audit` is added while `orders` runs, and `orders` gets no hook; a `live` setting of `email` changes with no hook but `settings_changed`; a `keeps_data` setting gives a new object that goes on; an input is added to `joined`, which begins again; `orders` is removed and `big-orders` waits | starting data |
| 4 | **Starts and settings of the flow.** `bootstrap: inputs`, `none`, a provider; buffer; join window; the switch; late and slow readers in the status; ports from the inputs | `graph/component_type.rs`, `ctl/data_flow.rs`, `definition/compile/inputs.rs`, `definition/compile.rs`, `lib_core.rs`, inspection | 600 | 300 | `audit` added late gets the present orders, then the changes; `history` gives `big-orders` its first data; a slow `email` is failed for its place, and a start ends the error | stores |
| 5 | **Stores and secrets.** The index store; needs become dependencies; secrets in settings; identity by name | `graph/component_type.rs`, new `graph/component_stores.rs`, `lib/src/state_stores/` | 350 | 0 | a scripted model with `needs: [indexStore]` gets the four indexes; it waits when no store is there | state on disk |
| 6 | **The library's own components on the contract** (three parts, one for each group)**:** the topology source, the source of configuration changes, the application source, reaction and results view (`with_component_fn`) | `graph/inspection.rs`, `management/change_source.rs`, `lib/src/application/` | 1,500 | 4,000 | the public tests of the application handles, on a new call site | - |
| 7 | **Tests off the old traits** (two parts)**.** What is left of `lib/tests` and the inline tests that build old objects | tests only | 1,000 | 15,000 | the same tests | - |
| 8 | **The old objects go:** five variants, traits, contexts, factories, data fields of `Instance`, and the modules of 8.2 marked 8. In five parts, a directory each, and each compiles | `eng/`, `ctl/`, `graph/{bootstrap, delivery, recovery, continuous_models, output, component}` | 300 | 32,000 | `cargo check` with `deny(unused)` back on for `eng/` | the query of today, if 5.8 is not done |
| 9 | **The registry holds types.** `ComponentTypeFactory`, claims, fingerprints and assessment go | `eng/{topology, specification, update_plan}.rs`, `definition/`, `management/` (36 files, about 110 calls). Two parts: the compiler, then `management/` | 900 | 5,000 | the tests of definitions | - |
| 10 | **Pipes and the written form** (plan 5.0e and 5.4) | `graph/pipe*`, `definition/compile/inputs.rs`, `definition/export.rs`, `eng/topology.rs`. Three parts: the compiler and the export, `eng/`, then `graph/pipe*` | 700 | 16,000 | a definition that names a pipe is refused; export and compile give the same text | - |

Sum: ten slices in 21 parts of at most a day (1: two, 2 to 5: one each, 6: three, 7: two, 8: five, 9: two, 10: three); about +7,700 and -74,500 lines, of which about 15,000 are tests.

**Two engineers at once, with no file in common:**

| Together | Why it works |
|---|---|
| 1a and 1b | Agree first on two things: `NodeObject::Component { descriptor, object }`, and the field of `ConstructionContext` that has the side. 1a returns the object; 1b takes it |
| 5 beside 2 or 3 | Slice 5 touches only the factory and the stores. The plan of `add` gets `index` through one function that 1b leaves in `component_type.rs` |
| 6 and 7 beside 3 and 4 | They need slice 2, and no file of `ctl/`. In slice 4 one of them owns `lib_core.rs` |
| the parts of 8, by directory | After the variants are out of `node.rs` |

Not at once: 2, 3 and 4 in `ctl/`. One writer there at a time.

**Inside 1b, in this order,** so that each step compiles: the variant in `node.rs`; `DataFlow` with `add`, `connect` and the mailbox task; `deploy`; the arm `Create`; the arm `Process`; the arm `Stop`; the test.

## 10. Risks and open questions

### Risks

| # | Risk | Guard |
|---|---|---|
| R1 | An object is lost: `Process` is aborted, or a hook panics, while the runner has it. The component can then never be stopped or disposed | The three rules of section 4, in slice 1b and not later. A test that aborts at each await |
| R2 | A stop waits for ever: an event is read by nobody, or `email` is asked to drain and `big-orders` never ends | The mailbox task; every wait has the deadline of its operation; at the deadline `Drain` becomes `Abort` |
| R3 | A shutdown loses accepted data in silence. `lib_core.rs:945 shutdown` goes to `cleanup`, which cancels everything first (`shutdown.rs:68`) | Slice 2: drain in data order, then cancel. Until then a host calls `stop()` first |
| R4 | D1 changes what a host sees: Quiescing and Quiesced no longer come in a stop. Tests that wait for them fail | Change them in slice 2, in one step with the state |
| R5 | `connect` or `built` is refused after the commit, for a reason that the plan did not see | Check with the contract's `Ports` in the plan; a refusal after the commit is an internal error with the runner's text |
| R6 | Two forms of components in one graph look connected and carry nothing | Section 2: the connect is refused |
| R7 | The new object is built after the old one is gone, as today. The model stages it before the switch (`unit_flow.qnt`, UF2). A build that fails leaves the component with no object, and `object_gone` then gives up its place | Accept in slice 3 and record it. The staged build is a step of its own |

### Questions

1. **A producer arrives later.** `big-orders` is in the graph, built and Blocked, and has never run. `orders` is added. In the model (cs, Blocked to Stopped) the object stays. The runner connects only a reader that has no object.
   a. The runner accepts `connect` and `disconnect` for a reader that does not work, and it begins again. b. The controller disposes the object and builds a new one. c. The component is not built before all producers are there.
   **Recommended: a.** It is a small change in the runner, and it is what the model says for a component that never ran. For one that has run, choice 13 stays: a new object. (c) is against T2.
2. **Who reads the events.** a. One task and a mailbox for each component. b. One more arm in each of the ten loops.
   **Recommended: a.** With (b) a new loop that forgets the arm hangs.
3. **The ports before the secrets.** `add` needs `ports(&settings)`. `email` has `token: ${secret:MAIL_TOKEN}`, not resolved yet.
   a. Resolve the settings of all components before the first `add`: a missing secret then holds the ports too. b. Give `ports` the settings with a stand-in text at each place marked `secret`, and refuse in the contract that ports depend on a secret. c. `add` and `connect` at the build of each component.
   **Recommended: b.** The plan of a definition needs the ports too, and a plan must not read secrets. With (c) `orders` and `email` are built side by side, and the connect waits for objects again. Limit of (b): a secret that is not a text needs its own stand-in, so the contract allows only texts.
4. **The end of a source by itself.** Today a graph whose components are all "exhausted" ends its run (`ctl/event_loop.rs:85-115`). `choices.md` 8 says that a `run` that returned changes nothing.
   a. The auto-finish goes. b. It counts `RunReturned`.
   **Recommended: a.** A `DrasiLib` runs until it is stopped.
5. **Does the drain of a stop have its own time?** Today one `cleanup_timeout` begins at `begin_drain` for the whole group (`drain.rs:34`), and the hooks get another one.
   a. Keep that. b. One deadline for each component.
   **Recommended: a.** The host sees one bound. At its end the components that still drain get `Abort`, and the answer of `stop()` names them.
6. **`Need::SecretStore`.** A component can ask for it, but nothing in `Build` gives access. a. Take it out of the contract until there is access. b. Leave it, as "the component waits until a secret store is there".
   **Recommended: a.** A need that gives nothing is a trap for an author.
7. **`joined` gets a third input while it runs.** By choice 13 it begins again and gets the present state of `left` and `right` again. A reaction would send its mails again. Nothing to decide here; slice 3 must make the plan say it ("`joined` begins again") before the change is applied.
8. **State domains that are given up on purpose** (`eng/retirement.rs`, `ctl/graph_control.rs`, `management/transitions.rs`). They guard the state of durable pipes. a. They go in slice 8. b. They wait for the logged graph.
   **Recommended: a**, if the owner agrees that no durable state exists between slice 8 and Stage 7. `data-path-seam.md` 2.15 (point 2) asked this before. I found no answer to it.

## 11. What I did not read

- `ctl/additions.rs`, `ctl/retire.rs`, `ctl/peers.rs`, `ctl/connections.rs`, `ctl/graph_control.rs`, `eng/addition.rs`; the bodies of the commands in `ctl/event_loop.rs` (160-1056). Slice 3 must read them: an addition may have a path to a build that is not in section 3.
- `definition/compile/slots.rs`, `settings.rs`, `isolation.rs`, `generated.rs`; `definition/export.rs`. Slices 4, 9 and 10 rest on `data-path-seam.md` there.
- `management/` apart from `runtime/update_planning.rs`: driver, pruning, transitions, references. `lib/src/application/`: only sizes and names, so the numbers of slice 6 are guesses.
- `rec/commit.rs` and `rec/preview.rs` in parts. The body of `graph/query*`: sizes only.
- `data-path-seam.md` sections 3 to 5, and the second half of `plumbing-differences.md`.
- The runner after its repairs. `runs` with "who asks", the number in `object_gone` and the refusals are from the brief.
- No sketch here was compiled. The numbers of lines to add are estimates.
