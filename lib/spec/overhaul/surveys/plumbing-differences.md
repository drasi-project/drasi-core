# Survey for stage 4: the plumbing rules and the code

Read on 2026-12-30 at commit 839af5104 (branch main-cg, with other people's uncommitted changes in `lib/spec` and the AGENTS.md files). Made by reading only. Nothing was built or run, except `rule_tests.py` and `rules.py --check`.

Paths are relative to `drasi-core/`. Short names used below:

- `CTL/` = `lib/src/graph/engine/controller/`
- `REC/` = `lib/src/graph/engine/controller/reconcile/`
- `LC` = `lib/src/graph/component/lifecycle.rs`
- `DEF/` = `lib/src/definition/`, `MGT/` = `lib/src/management/`
- `CON/` = `components/contracts/src/`

Line numbers will move. Function names are the safer guide.

"Seen" means I read the code. "Inferred" means I conclude it from code that I read. Section 7 lists what is open.

## 0. Four things to know first

1. **Stage 4 cannot close W3 and G2 fully without the data path.** Two holds exist because of how a pipe is bound and how starting state is read (1.B and 1.C). The plan says stage 4 does not touch the data path. I propose to narrow the header entry and close the rest in stage 5.
2. **Most connections do not have the `RequiresRunning` hold today.** The default is `Independent`, unless the input supplies starting state. For scripted components, which give no starting state, a producer that fails its start already changes nothing (`f_a_failure_under_running_readers_holds_back_only_itself`, `lib/tests/management/drasilib_api.rs:360`).
3. **Failure propagation is off by default.** Only DrasiLib's own generated connection (scheduled source to query) turns it on, at two places. No user gets it unless he writes it.
4. **P5 already works through DrasiLib.** A managed removal stops each running reader and leaves it Blocked (`waiting_restarts`, `MGT/runtime/apply.rs:338-385`). It is done as a `restart` of the reader that then waits. What is left of 4.3 is the graph's own interface and three refusals.

## 1. The differences

`dependency_wait.qnt` has no list of its own (its header, lines 65-69, points to the other two). So the "three headers" hold two lists: `component_state.qnt:117-150` and `graph_topology.qnt:95-173`.

### 1.A Failure moves along a connection (P3, P4, G2; header of component_state)

**Rule.** P4: "What a producer does is not a dependency: a producer that is not built, has stopped or has failed changes nothing in the state of its subscribers." And: "It never depends on a subscriber."

**Today.**
- `propagate`, `CTL/stop.rs:401-479`. With `propagate_failure` a failed producer gives each subscriber `failure = DependencyUnavailable` and stops it. With `fence_producer_on_failure` a failed subscriber does this to its producer.
- Called from `CTL/completion.rs:669` (`fail_operation`), `CTL/connections.rs:174` (damaged control), `CTL/operations.rs:270` (retirement quarantine).
- `force_scope`, `CTL/stop.rs:81-164`, widens a forced cancel along the same two flags (lines 133-144).
- Fields: `RelationshipPolicy`, `LC:1066` and `LC:1070`; both default to false (`LC:1085-1086`).

**Who reads or sets it.**
- DrasiLib sets both to true on its generated connection: `DEF/compile/generated.rs:145-146` and `lib/src/graph/query/pipeline.rs:588-589`. The second goes with stage 1's deletion of the older query path, if that is done first.
- Definition format: `CON/definition/entries.rs:471,474`; `CON/configuration_change.rs:570-572`; both JSON schemas in `components/contracts/schemas/`; `DEF/settings.rs:288-291`; `DEF/compile/inputs.rs` (`propagateFailure`, `fenceProducerOnFailure`, about 1011-1043); `DEF/export.rs:1405-1413`; `MGT/references.rs:761-762`; `lib/src/graph/engine/builder.rs:898-899`.
- Host SDK test corpus: `definition_corpus/diff.rs:858-882`, `documents/coverage/connections.yaml:33-34`, `examples/source-query-reaction.yaml` (about 2921-2945).
- Plugin SDK: no use found.
- Size: `propagate_failure` 41 references in 26 files; `fence_producer_on_failure` 29 in 18.

**Trap.** The set `propagated_stop` (`CTL/operations.rs:43`) does two jobs. It also carries a component's OWN stop after its OWN failure, with `failure_stop` (`operations.rs:44-47`; `completion.rs:409-412, 524, 611-612, 656-657`; `connections.rs:140`). It is read in `event_loop.rs:94,252,403`, `execute.rs:128`, `dependencies.rs:561` and `settle_propagated_stops` (`REC/waits.rs:134-165`). Deleting it breaks P3. Keep one set and call it what it is: a stop that is due after the component's own failure.

**Should be.** `propagate` goes, with its three calls. `force_scope` takes only the selection. The two fields leave the policy, the format, both schemas, the export and the references. The generated connection loses both. Then a failed query leaves its scheduled source running, and the reverse. That is what G2 says; see section 7 for what to check.

### 1.B A start is held behind a producer that does not run (P4, W3, G2; header of component_state)

**Rule.** W3: "A producer that is in the graph and does not run, or cannot be built, is not a finding and blocks nothing."

**Today.**
- `decide_start_members`, `CTL/start.rs:161-382`. Lines 296-324 answer `StartOutcome::Blocked` when a `RequiresRunning` producer does not run. The loop comment is at 147-152.
- `advance_additions`, `CTL/additions.rs:256-274`, holds an automatic start the same way (267-272).
- `deferred_update`, `CTL/event_loop.rs:1056-1093`, and `rebuild_waits_for_producers`, `MGT/runtime/update_planning.rs:1874-1900`, keep a state rebuild waiting for such a producer.
- The default: `DEF/compile/inputs.rs` `activations` (154-205), and 1034-1041. An input that supplies starting state gets `RequiresRunning`; every other input gets `Independent`. `RelationshipPolicy::query_input`, `LC:1101-1111`, does the same for the older path.
- The two generated sites set it by hand: `generated.rs:143`, `pipeline.rs:586` (also `pipeline.rs:193`).

**Who reads it.** 81 references in 29 files. Beside the above: `DEF/compatibility.rs` `activation` (2129-2206, the R1 cycle check), `DEF/export.rs:1329-1400`, `MGT/references.rs:424-427`, `MGT/findings.rs:213`, `lib/src/graph/engine/builder.rs:897`, `CON/component/compatibility.rs` (`Wait`), `CON/definition/entries.rs`, `lib/src/test_support/reconciliation/checks.rs:902,928`.

**Why it is not a plain deletion.** The hold protects the read of starting state at a start:
- The subscriber reads its producer's output through `read_when_ready` (`lib/src/graph/output/catalogue.rs:292-355`). While the producer is not ready the read waits. When the producer is Failed the read returns the error at once.
- So without the hold a query stays Starting until its source runs. If the source is Failed, or the wait runs out, the query becomes Failed. Limits seen: 30 seconds (`DEFAULT_SNAPSHOT_TIMEOUT`, `lib/src/graph/bootstrap.rs:165`) on one path, and the activation limit of 300 seconds (`LC:30`, used at `CTL/launch.rs:742`).
- That is worse than today: the producer would then change the subscriber's state to Failed.
- In the flow models the reader is Running and waits for its starting data. That is stage 5.

**Should be, in stage 4.** Remove the setting `activation` that a person can write, the enum from the public API, the R1 cycle check and its use for connections without starting state. Keep one private hold for a connection that takes starting state, and say so in the header. Stage 5 removes that hold with the new start.

**Results view.** The header says that a results view of a waiting producer is Stopped with an empty `waiting_for`, and listed as held back. The case is in `a_query_whose_source_is_removed_waits_and_then_reads_only_the_new_source` (`drasilib_api.rs:1773`). A results view takes starting state, so it belongs to the private hold above. The plan puts its fix in 4.6. It can only be closed there if the view may start without its rows.

### 1.C A subscriber waits for a producer that is present but not built (P4, W3, G2). NOT IN THE HEADER

This is the largest unlisted difference.

- `binding_dependencies`, `CTL/dependencies.rs:19-54`, used at `start.rs:226`: a component cannot start until each `required_for_binding` connection (the default) is Bound. `bind_ready_dependencies` (440-612, conditions at 489-530) binds only when both objects are built and neither has a failure. So a subscriber of a producer that is Pending or CreationFailed is Blocked.
- `creation_dependencies`, `dependencies.rs:56-139`: a component is not built while a `required_for_creation` producer or a `subscriptions` producer is not Created (95-121), or while a producer has a Binding failure (122-139). `undeclared_streams` (147-178) adds factories that bind their own inputs.
- `advance_additions`, `additions.rs:152-194`: a new subscriber stays Pending until its new producers are built.
- `realize` (`REC/realize.rs`): a subscriber's build is deferred with its producer's build.
- `connecting`, `dependencies.rs:216-296`: nothing in a connected part of the graph starts while a creation or a possible connection there is open. Used at `additions.rs:255` and `execute.rs:651`.
- At seeding: `CTL/deploy.rs` (`binding_failures.contains_key(&from)`, the `unavailable` closure and the outcome block).

Test that shows it: `f_ask_a_broken_instance_what_needs_fixing` (`drasilib_api.rs:319`): the build of `orders` fails, and `big-orders` is held back.

**What helps.** The graph can already start a component with no connection and connect it later: `unconnected_nodes_start_and_accept_late_wiring_*` (`lib/tests/reconciliation/deferred_dependencies.rs:758,763`). For a connection without starting state, a start before the bind is therefore possible.

**What hurts.** A late bind pauses both ends, so the subscriber goes Running, Quiescing, Quiesced, Running. And `first_input_starts` (`REC/preview.rs`, about 1135-1185) RESTARTS a running subscriber when its first connection with state is made. G2 says that no hook is called on it.

**Should be.** `creation_dependencies` keeps resources only. A start needs only that each named producer is present and fits. In stage 4 do this for builds (1.E) and for the start of a connection without starting state. The late bind with no pause needs the buffers at the OUT port, stage 5.

### 1.D A producer waits for its subscribers (P4; header of component_state)

**Rule.** P4: "It never depends on a subscriber."

**Two mechanisms, and only one is in the header.**

1. `waitForSubscribers`, in the engine `readiness_required`. `readiness_satisfied` (`additions.rs:329-342`, used at `start.rs:231-249`) holds the producer's START until its subscribers are ready.
   - **The header is wrong.** `component_state.qnt:141` says that the SUBSCRIBER sets `waitForSubscribers`. The setting is on the producer; it is refused on a component with no output (`DEF/compile/slots.rs:396-408`). The doc text at `CON/configuration_change.rs:365` has the same error.
   - Reads: 140 references in 55 files. Main ones: `lib/src/graph/engine/topology.rs`, `snapshot.rs:105`, `builder.rs`, `addition.rs`; `event_loop.rs:275-303` (a command that sets it while the graph runs); `completion.rs` about 151 (`StartupIncomplete`); `REC/validate.rs:49`, `commit.rs:538`, `preview.rs:247,420`; `lib/src/graph/control.rs:838` (`downstream_ready`); `lib/src/graph/runtime/{managed,configuration,inspection}.rs`; `MGT/{change,apply,isolation,transitions,intents,record}.rs`; `DEF/{compile,export,compatibility}.rs`, `DEF/compile/{slots,normal}.rs`; `CON/definition.rs:286`; both schemas.
2. `subscriber_holds_producer`, `LC:964-991`. **Not in the header.** An open connection to a built subscriber also holds the producer's start. It cites two archived models. Used at `dependencies.rs:29,45,329`, `CTL/deploy.rs` (the unbound branch), `lib/src/lib_core/api/state.rs:247`; undone by `release_unheld` (`dependencies.rs:391-438`).

`starts_after_subscribers` (39 references in 16 files) holds nothing at run time, as far as I found. DrasiLib reads it only to choose the default activation (`inputs.rs:195,296-311`, `export.rs:1329`) and in the R1 check (`compatibility.rs:2139-2173, 2250`).

**It is declared by four plugins that may not change before Gate A:** mssql (`src/lib.rs:109`), mysql (`src/coordinator.rs:69-80`), postgres (`src/lib.rs:266-289`), sqlite (`src/lib.rs:178-195`). So the field stays in `CON/component/description.rs` with no reader in DrasiLib, until those plugins move. These sources ask for it because a source without stored progress loses what it sends before a subscriber listens. That loss is stage 5's to solve (B rules).

**Should be.** `waitForSubscribers`, `readiness_required`, the command, `subscriber_holds_producer` and `release_unheld` go. `Wait`, `wait_cycle` and `cycle_culprit` in `CON/component/compatibility.rs:290-460` lose their only caller. `StartOutcome::StartupIncomplete` has no cause left from readiness.

### 1.E Orders between a producer and its subscriber (P4, plan 4.2). Partly not in the header

- Starts: subscribers first (`start.rs:163`, `additions.rs:287-290`).
- Builds: producers first (`additions.rs:141-194`, `realize.rs`, `deploy.rs`).
- Stops: `advance_stop` (`stop.rs:349-394`) stops producers first and holds a subscriber's stop while its producer's stop is open.
- `cleanup_blockers` (`CTL/shutdown.rs:19-59`): one component's failed clean-up blocks another's stop, to protect replay progress.
- Removal: subscribers are retired before producers. Pauses go upstream first.
- `checks::Rule` (`lib/src/test_support/reconciliation/checks.rs:482-524`) turns these orders into hard test failures. **To delete:** `ProducersBeforeSubscribers`, `ReadersStartFirst`, `StartAfterBinds`; `SubscribersRemovedFirst` when the engine no longer keeps it. **To keep:** `ResourcesBeforeUsers`, `UsersBeforeRelease`, `ResourceDependencies`, `UnbindBeforeRemoval`, `ReplaceRetiresFirst`, `RestartAndUpdateOrder`, `DirectivesAfterCommit`. `BindAfterEndpoints` and `UpstreamBindsFirst` are about pipes and go in stage 5.
- `lib/AGENTS.md` ("Reconciliation orders its steps by data dependencies") states these orders and must change with them. Rule 15 of `lib/spec/rules/drasilib-as-a-unit.md` describes this order and is marked "Today"; it changes with the code.

**Caution.** Subscribers-first is what keeps a volatile source's first records from being lost today. The rule asks for no order. It does not forbid one. Removing the start order before stage 5 can lose data in tests. Remove the CHECK and the waits in stage 4, and leave the harmless sort in place until stage 5.

### 1.F Removal (P5, T3; both headers)

**Rule.** T3: "A removal is never refused." P5: each started subscriber "finishes its work, is stopped, and is Blocked".

**Works today, through DrasiLib.** `without_removals` (`MGT/runtime/apply.rs:517`) compiles each reader again so that it waits for the name. `waiting_restarts` (338-385) restarts each reader that is active: stop with a drain, and the start waits because `awaits()` is true (`dependencies.rs:301`, `start.rs:226`). `resolved_recreations` (298-335) builds a reader anew when its factory binds its own inputs.

**Still refused.**

| What | Where |
|---|---|
| A reader that has no entry (a supplied object) | `apply.rs:580-592`, "cannot wait for it (…); remove it too"; `waiting_readers`, `MGT/runtime/hosted.rs:199-` |
| A host removes a store or provider that its own component uses | `compile_host`, `hosted.rs:18-` |
| `Runtime::remove_owned_with`: "Depended on by: …" | `lib/src/graph/runtime/configuration.rs:227-255` |
| The graph's own interface: `RemovalPolicy::Reject` | `remove_components`, `REC/preview.rs:365-465` (error at 375-377; orphan 387-398; closure 371); `RemoveComponents` 553-567; `Unbind` 598-636; `RemoveResource` 688-745 |
| `Drain` with a reaction that only accepts, or a component outside the boundary | `preview.rs`, about 1257-1290 |

**A test contradicts the rule by name.** `test_remove_source_with_dependent_query_fails` and `test_remove_query_with_dependent_reaction_fails` (`lib/src/lib_core/tests/lifecycle_events.rs:753,782`) assert that `DrasiLib::remove_component` fails. They use `declare_query`, the older path that stage 1 deletes. I infer that the refusal comes from the missing entry (row 1) or from `remove_owned_with`.

**`RemovalPolicy` users.** 82 references in 33 files. In production: `lib/src/graph/runtime/graph_query/lifecycle.rs:235`, `graph_query/update.rs:347`, `query_assembly/update.rs:117`; re-exported at `lib/src/graph.rs:389`; one example, `examples/runtime/graph.rs:456`. All others are tests. The three production uses belong to the older query path; check them after stage 1.

**Cascade.** A cascade removes components that the request did not name. The rule removes only what the change names.

**Should be.** The enum goes. A removal takes the named components. Each subscriber keeps its connection as a wait for a name. A supplied object waits in the same way: its record needs `awaiting` without a definition entry. `orphan_permitted` (39 references in 24 files) loses its meaning, because every removed producer leaves such a wait.

**Naming.** "Restart" in the journal for a reader that is only stopped is confusing. It is recorded as a directive. Prefer the model's path in the controller: a component that is active and has an absent producer is stopped (`lostInput`).

### 1.G A connection that does not fit (P7, T2, D1 to D3, W3; both headers)

**Rule.** P7: "accepted. The subscriber is Blocked, and its producer is not held back." T2: a part that does not fit "is never a fault".

**Today, at the bind.**
- `check_edge_compatibility` (`CTL/compatibility.rs:72-153`), `check_relay_subscribers` (270-331), `check_bootstrap_edge_compatibility` (394-516) return `GraphError::Incompatible`, which is terminal (`LC:476`).
- `record_incompatible_edge` (523-544) sets the edge to `BindingState::Failed`, and gives the subscriber a FAILURE with realization Blocked. **The model does not allow a failure on a Blocked component.**
- `clear_resolved_incompatibilities` (`REC/realize.rs:232-275`) clears it when either side changes. So T4 works.
- `is_edge_incompatibility` (548-566) does not include `CatchUpUnavailable` (`port_progress.rs`).
- `BindingState::Failed` is written at `dependencies.rs:521,603`, `compatibility.rs:530`, `CTL/deploy.rs` (pipe error branch), `execute.rs:490`, `realize.rs:473`, and read at `realize.rs:255`. Some of these are real pipe failures, not misfits. Do not merge the two.

**Today, at a slot. Not in the header.** `declared_description` (`compatibility.rs:24-67`): a resource that does not fit gives the same Binding failure and Blocked (`completion.rs`, about 235-245). T2 says that such a component "cannot be built": it must be **Pending** with a finding.

**Today, at a request.** Check point 1 (`DEF/compatibility.rs`, M1) refuses a whole definition when a requirement does not match. In the design:
- a fault (T1): the subscriber's kind does not have the IN port, a slot that does not exist, a required slot not bound, a cycle, a scope requirement that only the host can meet;
- a finding (T2): the producer lacks the OUT port, or it has another kind; a store that is present but does not provide what a slot requires.
- `validate_edge_contract` (`preview.rs`, about 1498) refuses at the engine too.

Claims on ports, the match of a pipe, and the recovery checks (`match_input`, `Site::Output`, `Site::Input`, `PipeEntry`, `PipeKind`, `recovery`, `CatchUpUnavailable`) are K2 and stay until stage 5.

**What a finding must say (D2).** `Problem::DoesNotFit { cause }` (`lib/src/status.rs:70`) holds only text. It must name the other part, what it must provide, and whether the component cannot be built or cannot start. `Problem::fix` gives only `ChangeDefinition` (line 97).

**Should be.** A new wait, for example `DependencyWait::DoesNotFit { part, requires }` (`LC:548`), on an edge that is Declared. No failure on the component. `lib_core/api/state.rs` and `findings.rs` read the wait.

### 1.H What needs fixing (P13, V1, V2, W4; both headers)

**Today there are two functions, and both follow the old rule.**
- `graph_state`, `lib/src/lib_core/api/state.rs:65`: from the running graph. `waits` takes every producer that is not active, and `roots` follows them through other components.
- `findings`, `MGT/findings.rs:106-300`: from the definition, for `preview`, `validate` and the answer of `apply`. It holds back each reader of a component that cannot be built, and of one that cannot start across `RequiresRunning`, to a fixed point.

**In the model** (`causeRoots`) the causes of a component are only: itself, an absent producer, a component that holds the resource that it waits for. Causes do not pass through a producer that is present.

**Also different.**
- `findings` has nothing for a connection that does not fit (`Problem::NotInGraph` and `ResourceMissing` only).
- No entry names a component that HOLDS a resource (P6, P13). `resource_problem` has a clean-up text only.
- `validate` works on the current instance as a whole apply, not on an empty graph (header of graph_topology).
- `blocked_will_start` (`state.rs:220-285`) decides Changing or Settled from pipe conditions. It shrinks a lot with 1.C and 1.D.
- A named identity provider that is absent: the model gives one extra finding `identity`; the code gives only the provider.
- `f_a_refused_update_holds_back_its_readers` (`drasilib_api.rs:390`) already branches on whether `email` is active. It accepts either behaviour.

**Should be.** One function over (requirements, parts present, states). The state part is empty for a proposed graph.

### 1.I Other differences I found

| Rule | Code today | Where |
|---|---|---|
| P8: the graph retries a failed `stop` or `dispose` by itself | It does not. The component waits for a request. `lib/AGENTS.md` says so; the header does not | `fail_operation`, `completion.rs:513-673` |
| P9: a start of a damaged component builds a new object and starts it; a stop builds and leaves it Stopped | The start answers `StartFailed` | `start.rs:199-203` |
| P9: after a failed creation a start is not valid | `Runtime::start_component` retries the creation and then starts | `lib/src/graph/runtime.rs`, about 588-606 |
| P8, P9: a retry request is always valid in Failed | A reconciliation retry refuses a terminal failure except for a creation; the public retry works because it goes through stop and start | `REC/preview.rs:746-790`; `runtime.rs:607-609` |
| T1: an entry whose kind is not installed is refused | A NEW component waits with `DependencyWait::Factory`. The header mentions this as an abstraction (lines 192-198) | `DependencyWait::Factory`, `LC:548-` |
| P11: a node that waits for its change | No all-or-nothing change exists. Not stage 4 | none |
| G9: a reader that lost its place is failed, and a start request ends it | No code. The nearest is `PipeError::Lagged`, a terminal processing failure (`LC:499`). Stop after a failure uses `StopMode::Abort` only when the slot is DAMAGED, else `Drain` (`launch.rs`, about 1173) | see below |

**The stop after a failure is a drain today.** P3 says that a failure stops the component "at once, without a drain", and G9 asks for `StopMode::Abort`. `CTL/launch.rs` (Operation::Stop) chooses Abort only from `lease.slot.damage()`. An ordinary failure gets Drain. This is not in the header and matters for 4.7.

## 2. One state

### 2.1 The types

| Type | Defined | Values | Public |
|---|---|---|---|
| `LifecycleState` | `lib/src/graph/component/lifecycle/model.rs:39` | the 12 of the model | yes, `graph.rs:387`; `ComponentInfo.state` |
| `RealizationState` | `LC:124` | 6 | yes, `graph.rs:389`; field of `ObservedComponent` |
| `ComponentLifecycle` | `LC:137` | 7 | yes, `graph.rs:383`; field of `ObservedComponent` |
| `ComponentStatus` | `lib/src/component_events.rs:84` | 8: Added, Starting, Running, Stopping, Stopped, Removed, Reconfiguring, Error | yes, `lib.rs:324` |

`ObservedComponent::state()` (`model.rs:251-258`): the realization unless it is Created, else the lifecycle; and Stopped with a non-empty `waiting_for` and no failure is Blocked. So Blocked has two encodings today.

`ComponentStatus` is not stored. `observed_status` (`lib/src/graph/runtime/events.rs`, 165-195) computes it. Added and Removed are events, not states. Error covers Failed and CreationFailed. Reconfiguring covers Quiescing and Quiesced. Pending and Blocked have no value of their own: they show as Added (the `initial` argument).

### 2.2 References (Rust files, by `rg`; tests inside `src` are counted with their folder)

| Type | All | Without `components/legacy` | Largest readers |
|---|---|---|---|
| `LifecycleState` | 413 in 59 | 392 in 55 | lib/tests 201, lib/src about 135 |
| `ComponentStatus` | 908 in 119 | 216 in 27 | `lib/src/graph/runtime` 64, `lib_core/tests` 38, `event_history` 27, `test_fixtures.rs` 19, `queries/tests` 22 |
| `RealizationState` | 256 in 72 | 256 in 72 | engine 111 in 26 files, lifecycle 29, runtime 29, `MGT/runtime` 18 |
| `ComponentLifecycle` | 396 in 99 | 396 in 99 | engine 139 in 29 files, runtime 46, lifecycle 33, host-sdk tests 32 |

Outside `lib`, the only production reader of the two halves is `components/instance-host/src/host.rs:26-27, 253, 261` (one readiness check). The Host SDK's other uses are tests. No plugin, no contract type and no ABI type carries any of the four. `components/legacy` is not built. No file of `drasi-server` or `learning-drasi-server` names them, by the same search.

### 2.3 The cheapest order

1. Replace `ComponentStatus`. Events carry `LifecycleState`, and an event kind Added, Changed or Removed. About 216 references, half in tests. No engine file changes. It can run beside engine work.
2. Move every READER of `.realization` and `.lifecycle` outside the engine to `.state()`: runtime, management, lib_core, instance-host, tests. No behaviour change.
3. In the engine, make `publish_state` (`CTL/observations.rs:296`) and its helpers (`publish_disposing` 172, `publish_creating_if_pending` 206, `publish_stopping_if_started` 227) the only writers. Today `publish_state` is described as a test helper. Direct writes sit in `start.rs`, `waits.rs`, `deploy.rs`, `realize.rs`, `completion.rs`, `stop.rs`, `compatibility.rs`, `dependencies.rs`.
4. Replace the two fields by `state`. Then delete both enums and `LifecycleState::published`.

Do 1 early. Do 2 to 4 AFTER the steps of 4.2 to 4.4, because those delete many of the readers. About 180 files read `.realization` or `.lifecycle` by a rough search (717 lines); the search also matches other fields named `lifecycle`.

**Trap.** Blocked by a wait keeps the realization Created today. Code that asks "is the object built?" uses `Created`. With one state, built and Blocked is one value, so "built" needs its own fact. `ObservedComponent::build_deferred()` and `build_queued()` (`LC:645`) show the same need.

### 2.4 The two retry paths

- **Retry of a failed creation.** Model: CreationFailed to Creating. Code: `DesiredMutation::Retry` puts the component in `forced` and then `replace` (`REC/preview.rs:746-790`). `stop_instance` publishes Disposing for a component whose realization is not Pending (`REC/waits.rs`, about 470-478), so the path is CreationFailed, Disposing, Pending, Creating.
- **Retry of a started component.** Model: Failed to Starting. Code: `restart`, then `stop_instance` calls `acknowledge_stop` (`stop.rs:28`), so the path is Failed, Stopped, Starting. The public `retry_component` (`lib/src/lib_core/api.rs:522`) goes through `Runtime::start_component`, which calls `handle.stop()` and then `handle.start()` (`runtime.rs:607-609`): the same detour.

Every single change on both detours is a legal pair of the model, so `conformance.py` cannot see them. Only a check of the PATH, or a test that records the states, can (4.8).

## 3. Tests that assert today's behaviour

"Rewrite" means the test keeps its subject with the new expected result. Lines are of the assertion or the function.

### 1.A failure propagation

| Test | File | Do |
|---|---|---|
| `explicit_failure_propagation_stops_only_its_dependent_closure` | lib/tests/reconciliation/controller.rs:2137 | delete; replaced by a `p4_g2_` test |
| `a_failed_subscriber_fences_only_the_producer_that_requested_it` | same:2277 | delete |
| `stop_during_failure_cleanup_*` | lib/src/graph/runtime/tests/group_lifecycle.rs:327 | rewrite without the flag |
| `propagated_stop_keeps_the_failure_that_explains_it` | lib/src/graph/component/lifecycle/tests.rs:363 | delete, or keep for the own failure |
| `a_component_that_asks_for_scheduled_work_gets_a_scheduled_source` | lib/src/definition/compile/tests/generated.rs:123 | rewrite two lines |
| `references_outside_config_compile_to_their_values_…` | lib/src/definition/compile/tests/run_values.rs:108 | remove the keys |
| `a_definition_compiles_to_components_connections_and_derived_settings` | lib/src/definition/compile/tests/connections.rs:129 | remove the keys |
| `policy_keys_update_the_connection` | lib/src/management/change/tests/scenarios.rs:1400 | remove the keys |
| `settings_take_references_and_the_structure_check_locates_a_bad_value` | components/contracts/src/definition/tests.rs:384 | use another key |
| corpus: `diff.rs:858-882`, `connections.yaml` | components/host-sdk/tests/definition_corpus | remove the keys |

### 1.B RequiresRunning

| Test | File | Do |
|---|---|---|
| `explicit_activation_coupling_blocks_only_the_declared_dependency` | controller.rs:1310 | delete |
| `a_start_that_waits_for_its_producer_is_blocked_until_the_producer_runs` | controller.rs:1407 | delete; it asserts the opposite of W3 |
| `a_stop_request_withdraws_a_start_that_waits` | controller.rs:1463 | rewrite with an ABSENT producer (P9) |
| `finding_06_activation_deadlocks` | lib/src/definition/compatibility/tests.rs:1086 | delete |
| `a_paired_provider_makes_its_source_start_after_its_readers` | same:1100 | delete |
| `an_input_from_a_source_with_a_paired_provider_does_not_wait_for_it`, `an_input_from_a_source_that_waits_for_its_subscribers_does_not_wait_for_it` | compile/tests/connections.rs:293,323 | delete |
| `the_activation_wait_graph_refuses_a_cycle_at_the_setting_that_closes_it` | components/contracts/src/component/compatibility/tests.rs:278 | delete |
| `a_kind_change_without_id_is_a_deletion_and_an_addition`, `policy_keys_update_the_connection` | scenarios.rs:432,1410 | remove the key |
| `required_connections_wait_for_later_producers_and_roundtrip_*` | deferred_dependencies.rs:1006,1011 (setting at 789) | rewrite |
| `a_reader_of_a_producer_that_does_not_start_*` | lib/tests/management/reconciliation_order.rs:1220,1225 | rewrite in stage 5 (queries, starting state) |
| `a_query_reading_an_absent_source_waits_until_a_merge_adds_it` | drasilib_api.rs:1141 | keep; the comment at about 1164 describes the older rule: `email` runs beside a Blocked producer, and that is now right, not a difference |
| corpus: `compatibility-r1-activation-cycle.yaml` | host-sdk definition_corpus/documents/refusals | delete |

### 1.C not built

| Test | File | Do |
|---|---|---|
| `f_ask_a_broken_instance_what_needs_fixing` | drasilib_api.rs:319 | rewrite: `holds_back == ["orders"]` |
| `e_a_retryable_failed_creation_holds_back_only_its_dependants` | larger_graphs.rs:567 | rewrite: holds back nothing else |
| `explicit_creation_dependency_blocks_when_its_required_instance_is_unrealized` | controller.rs:2351 | delete with `requiredForCreation` |
| `independent_branch_survives_partial_binding_creation_failure` | controller.rs:1191 | rewrite: 442 is Created. (Its failure is a pipe error, so stage 5 deletes it) |
| `missing_dependencies_wait_and_are_created_when_available` | lib/src/graph/runtime/tests.rs | read; likely rewrite |

### 1.D producer waits

| Test | File | Do |
|---|---|---|
| `readiness_autostart_waits_for_connected_downstream_not_unrelated_components` | addition_control.rs:276 | delete |
| `startup_wait_requires_actual_readiness_and_resets_on_a_new_start` | addition_control.rs:738 | delete or rewrite |
| `individual_source_continuous_model_reaction_additions_can_be_connected_incrementally` | addition_control.rs:622 | remove the setting |
| `wait_for_subscribers_is_stored_as_readiness` | compile/tests/slots.rs:288 | delete |
| `slots_and_fields_a_component_cannot_use_are_refused` | slots.rs:225 | remove one case |
| `streams_auto_start_input_merge_recovery_and_wait_for_subscribers_update_the_component` | scenarios.rs:508 | remove the part, rename |
| `a_structural_field_written_equal_to_its_default_changes_only_the_record` | scenarios.rs:148 | use another field |
| `subscription_pipes_preserve_endpoint_observations_without_binding_claims`, `source_query_reaction_subscriptions_are_first_class_pipe_nodes` | lib/tests/graph/graph_entities.rs:761,918 | remove the setting |
| the catalogue test | reconciliation_order.rs:228 | remove the entry |
| `readiness_is_explicit_persistent_and_tracks_all_current_downstream_peers` and others that read `downstream_ready` (27 lines) | lib/src/graph/control/tests.rs | go only if the peer channel's readiness goes; that is separate |
| corpus: `diff.rs:691-711`, `the_normal_form_document_exports_in_normal_form`, `components.yaml`, `normal-form.yaml` | host-sdk | remove the key |

### 1.E orders

The catalogue tests, `a_chain_is_built_and_removed_in_data_order` and `a_producer_added_with_two_readers_*` (`reconciliation_order.rs:894-1268`) use `checks::ordering`. They pass while the engine keeps its order. `a_chain_is_built_and_removed_in_data_order` goes with the order.

### 1.F removal

| Test | File | Do |
|---|---|---|
| `test_remove_source_with_dependent_query_fails`, `test_remove_query_with_dependent_reaction_fails` | lib_core/tests/lifecycle_events.rs:753,782 | delete (or stage 1 does) |
| `subscriptions_are_declared_with_nodes_and_enforce_graph_removal_policy` | graph/runtime/tests.rs:786 | rewrite |
| `resource_removal_requires_dependents_to_be_removed_explicitly_or_cascaded` | resource_dependencies.rs:673 | rewrite (P6) |
| `acceptance_only_reaction_rejects_handled_drain_before_any_lifecycle_change` | reconciliation.rs:1287 | delete |
| `permissible_orphan_is_visible_exportable_and_can_be_rebound` | reconciliation.rs:1021 | rewrite: the subscriber is Blocked |
| `publication_assertion_rejects_unbinding_its_output_before_mutation` | transactions/transaction_model.rs:1708 | read; an opt-in recovery assertion |

Another 21 test files only PASS a policy as an argument. They change one line each: `lib/src/graph/engine/{tests,port_progress/tests}.rs`, `port_progress/tests/catch_up/subscription_property.rs`, `REC/tests.rs:224`, `MGT/runtime/tests/recovery.rs:248`, `lib/tests/lifecycle/{task_execution,component_object_lifecycle}.rs`, `lib/tests/observability/graph_observability.rs`, `lib/tests/graph/{component_identity,component_description,graph_entities}.rs`, `lib/tests/reconciliation/{reconciliation,controller,addition_control,resource_observation}.rs`, `lib-integration-tests/tests/{application_admission,qos/replay/shared}.rs`, `components/host-sdk/tests/{plugin_pipeline/input_bindings,network_loopback/sse_tests}.rs`, and `examples/runtime/graph.rs`.

### 1.G does not fit

| Test | File | Do |
|---|---|---|
| `incompatible_edge_fails_on_its_subscriber_*`, `binding_an_incompatible_edge_later_fails_without_rejecting_the_change` | lib/tests/graph/component_description.rs (helper at 412) | rewrite: Blocked, a wait, no failure |
| `changing_either_side_clears_the_failure_*` | same:562 | rewrite, name `t4_d3_…` |
| `resource_bindings_are_checked_against_declared_requirements` | same:640-690 | rewrite: Pending |
| the refusals in `bootstrap_binding.rs` (helper `assert_refused`, 326; 677) | lib/tests/recovery | rewrite, or stage 5 |
| `a_subscriber_that_cannot_catch_up_is_refused_at_bind` | port_progress/tests/catch_up.rs:1979 | stage 5 |
| `failed_optional_binding_never_becomes_available_idle_or_exhausted` | controller.rs:2462 | keep; a pipe failure |
| `pipe_observations_preserve_generations_and_original_failure_references` | graph_entities.rs:2187 | read; pipe failure or misfit |
| `partial_resource_cleanup_keeps_revoked_bindings_quiesced_until_explicit_replacement` | reconciliation.rs:3362 | keep; a clean-up failure |
| host-sdk: `delivery_reaction_edges_follow_described_delivery` (783), `graph_refuses_volatile_queries` (storedproc.rs:811), `replay_bound_to_volatile_progress_is_refused_at_binding` (binding.rs:110), `postgres_durable_progress_requirements_are_refused_at_binding` (recovery.rs:540), and `mysql_replication/main.rs:1398`, `postgres_components/main.rs:1280` | components/host-sdk | claims at a port: stage 5. In stage 4 only the shape of the assertion changes |
| bridge: `durable_sender_refuses_a_volatile_producer` (498), `durable_cut_drains_through_journal_progress` (1545) | components/bridge/tests | the same |
| `a_merge_that_declares_a_store_a_waiting_component_cannot_use_is_refused_as_the_whole_definition` | drasilib_api.rs:2109 | rewrite: accepted, Pending |
| `a_slot_requires_a_storage_service_of_its_store` and the other refusals of a store that does not fit | definition/compatibility/tests.rs | rewrite as findings |

Containers: the mysql and postgres tests are ignored by default. A plain `make test` does not show that they broke.

### 1.H needs fixing

`f_…` tests in `drasilib_api.rs`, the `found()` helper there (it compares the answer with the list, V2), `c_`, `e_` and `i_` in `larger_graphs.rs`. Most hold as they are. The one in 1.C changes.

### Tests on hold

`.claude-session-backup/on-hold-2026-12-30/larger_graphs_dependants.rs` (291 lines) was in `lib/tests/management` while this survey ran and has since been moved out. It is not in git and `main.rs` never named it. Of its ten tests:
- usable for the new rule after small edits: `b_a_fan_in_without_one_source_…`, `b_a_chain_without_its_middle_…`, `d_removing_the_middle_of_a_chain_…`, `d_removing_one_side_of_a_diamond_…`. Only the DIRECT reader is Blocked now, not every reader downstream.
- assert the old rule, delete: `a_each_producer_starts_before_its_subscribers`, `e_a_failed_branch_…`, `e_a_failed_creation_…`, `f_a_stop_in_the_middle_blocks_each_dependant`, `h_a_refused_update_in_the_middle_…`. Turned round, each is a good `p4_g2_` test.

## 4. Tests that already check a rule

`rule_tests.py` today: 111 rules, 5 with a test (all in group U), 26 tests. No test is named for P, K, T, D, V or W. `rules.py --check` passes.

I judged fit from the name, the doc text and, for the drasilib_api, larger_graphs and controller tests, partly the body. A writer must read each body before renaming. "Now" means the test should pass as it is.

| Rule | Test | File |
|---|---|---|
| P1 | `the_states_are_the_models`, `every_published_pair_has_one_state` | lifecycle/model.rs |
| P2 | `the_transitions_are_the_models`, `the_states_of_each_hook_are_the_models` | lifecycle/model.rs |
| P2 | `initialized_once_across_restart_and_temporary_pause`, `failed_initialization_disposes_partial_resources_without_start_or_stop` | lib/tests/lifecycle/component_object_lifecycle.rs |
| P3 | `a_start_that_fails_is_stopped_before_it_is_failed`, `a_processing_failure_is_stopped_before_it_is_failed`, `a_removed_component_is_stopped_then_disposed_then_deleted` | controller.rs:1863,1868,1624 |
| P4 | `f_a_stop_in_the_middle_leaves_upstream_untouched` | larger_graphs.rs:769 |
| P4, G2 | `f_a_failure_under_running_readers_holds_back_only_itself` | drasilib_api.rs:360 |
| P5, T3 | `removing_a_producer_leaves_its_reader_waiting_until_the_name_is_added_again`, `a_merge_that_removes_a_producer_leaves_its_reader_waiting` | drasilib_api.rs:1600,1649 |
| P5 | `d_adding_the_removed_middle_again_brings_every_dependant_back` | larger_graphs.rs:487 |
| P6 | `failed_cleanup_retains_all_dependencies_until_retry`, `actual_dependencies_order_construction_replacement_and_shutdown` | resource_dependencies.rs:310,262 |
| P8 | `e_a_build_that_always_fails_retryably_settles_at_the_retry_limit`, `e_a_start_that_always_fails_retryably_settles_at_the_retry_limit` | larger_graphs.rs:629,669 |
| P8 | `the_graph_retries_a_failed_creation_up_to_its_limit` | lib-integration-tests definition_seeding.rs |
| P9 | `start_and_stop_requests_are_refused_after_a_failed_creation` | reconciliation.rs:1650 |
| P9 | `e_a_retry_brings_the_failed_branch_back`, `e_a_retry_of_the_failed_creation_brings_the_island_back` | larger_graphs.rs:520,539 |
| P10 | `component_removal_is_replayable_and_erases_state` | managed_identity.rs |
| P12, P13 | `i_one_request_with_several_changes_settles_and_its_findings_match` | larger_graphs.rs:880 |
| P13 | `h_a_refused_update_in_the_middle_fails_only_that_component` | larger_graphs.rs:857 |
| P14 | `j_shutdown_of_the_mixed_graph_stops_and_disposes_each_component_once` | larger_graphs.rs:935 |
| K4 | `a_declaration_outside_the_kinds_lists_fails_creation`, `an_instance_that_differs_from_its_factory_declaration_fails_creation` | component_description.rs |
| K5 | `identity_is_asked_of_the_scope`, `a_scope_has_secrets_and_identity_from_the_stores_and_providers_it_sees` | definition/compatibility/tests.rs |
| K6, T1 | `a_cycle_closed_through_a_waiting_name_is_refused_at_the_entry_that_closes_it` | drasilib_api.rs:1487 |
| T1 | `one_name_in_two_role_sections_is_refused` | drasilib_api.rs:1547 |
| T2, W2 | `a_component_on_an_absent_store_is_pending_until_a_merge_declares_it`, `a_component_with_an_absent_identity_provider_is_pending`, `an_absent_default_store_makes_each_component_that_takes_it_pending` | drasilib_api.rs:1323,1440,1467 |
| T2, W2 | `a_kind_that_requires_secrets_of_its_scope_waits_for_a_secret_store`, `a_kind_that_requires_identity_…` | drasilib_api.rs:2340,2367 |
| T2, W3 | `an_input_on_an_absent_pipe_store_is_blocked_until_a_merge_declares_it`, `a_query_with_an_absent_bootstrap_provider_is_blocked` | drasilib_api.rs:1375,1413 (the first goes with K2) |
| T4 | `c_a_merge_that_adds_the_absent_middle_starts_the_rest_of_the_chain` | larger_graphs.rs:453 |
| T4 | `an_input_waits_then_binds_once_across_a_rename_and_a_reuse_of_its_name` | drasilib_api.rs:1278 |
| D1 | `a_clean_definition_has_empty_findings` | drasilib_api.rs:1583 |
| V1, V2, W4 | `a_query_reading_an_absent_source_waits_until_a_merge_adds_it` | drasilib_api.rs:1141 |

The `u1_` to `u4_` tests that also touch P or T rules (for example `u1_a_component_waiting_for_an_absent_producer_is_a_wait`) can take a second id. The naming rule allows two.

**Partly covered:** P1 (only the table, not "one published state"), P7 (only the old form), P10 (no single test that walks stop, failure, replacement and shutdown), P13 (no test that the named fix is a VALID request for each problem).

**No test that I found:**
- P7 in the new form; P11 (needs the all-or-nothing change, not stage 4)
- P8 for a failed stop or dispose, because the code does not do it
- P13 for a component that holds a resource
- K1, K2, K3
- D2, D3
- W1 as a rule of its own (the `found()` helper is close)
- W3 for "a producer that cannot be built blocks nothing"
- G9

## 5. What the scripted components can and cannot do

File: `lib/tests/support/scripted.rs` (783 lines). `Script` scripts and records Build, Initialize, Start, Pause, Resume, Stop, Dispose, Update. Outcomes: Succeed, FailRetryable, FailTerminal, Hold(Gate).

| Need | Can it? | How |
|---|---|---|
| Hold a producer in Creating or Starting while its subscriber starts | yes | `script.hold("orders", Hook::Build)` or `Hook::Start` |
| A producer that is Stopped | yes | `autoStart: false` or `stop_component` |
| A producer that is Failed or CreationFailed | yes, at start or build | `script.next(…, FailTerminal)` |
| A producer that FAILS WHILE IT RUNS | **no** | `Source::next` waits for ever; there is no scripted processing failure or worker failure |
| A producer that waits (Pending, Blocked) | yes | an absent store with `KEEPER`, or an absent producer |
| Remove a producer under a running subscriber | yes | `remove_component` |
| See that the stop was a drain | **no** | `stop(&mut self, _: &StopContext)` ignores `StopContext::mode()`; `Call` has only a `dispose` field |
| A connection that does not fit | **no** | all ports have one schema, one name (`in`, `out`) and no claims |
| A store that does not fit a slot | **no** | `KEEPER.state` asks for the purpose only, no capability |
| A damaged object (panic) | **no** | no Panic outcome |
| Give or take starting state | **no** | `ComponentDescription::undeclared()`, no state lane |
| Read the list of what needs fixing | yes | `lib.needs_fixing()`, `lib.settled(revision)` |
| Read every state a component passed through | **no** | `wait_status` polls each 10 ms. A detour (2.4) is not seen |

**To add, about 150 lines:**
1. `Call.stop: Option<StopMode>`.
2. `Outcome::Panic`.
3. A processing failure on demand: `script.fail_running("orders", retryable)`. Use `Component::worker_failures`, or let `next` wait on the script.
4. A kind with an OUT port of another schema, and one with no OUT port of the name that the reader asks for.
5. A keeper that requires a capability of its store.
6. A recorder of states from `lib.watch()` or the event stream, that gives each state in order.

The kit of stage 5 will replace the data side. Items 1, 2, 4, 5 and 6 carry over.

## 6. Proposed steps

Lines are rough guesses of changed lines with tests. "Red first" are tests that must fail before the change. Each step ends with a workspace that builds, and deletes or narrows its entry in the model header in the same commit.

| Step | Rules | What | Files | Lines | After |
|---|---|---|---|---|---|
| **S1** | none | Extend the scripted components (section 5) | tests/support/scripted.rs | 200 | nothing |
| **S2** | P, T, V, W | Rename the tests of section 4 | tests only | 60 | nothing |
| **S3** | P1 | `ComponentStatus` out; events carry `LifecycleState` and Added, Changed, Removed | component_events.rs, graph/runtime/events.rs, observability/event_history.rs, component_graph, tests | 450 | stage 1's test deletions, to avoid double work |
| **S4** | P3, P4, G2 | Failure propagation out of the engine. Rename `propagated_stop` | CTL/stop.rs, completion.rs, connections.rs, operations.rs, query/pipeline.rs, compile/generated.rs, controller tests | 350 | S1 |
| **S5** | P4 | The same two keys out of the definition format | contracts entries, configuration_change, two schemas, DEF settings, inputs, export, MGT references, corpus | 250 | S4 |
| **S6** | P4 | `waitForSubscribers` and `readiness_required` out of the engine and the format; no reader of `starts_after_subscribers` | 55 files, mostly one or two lines | 700 | S5 (same format files). Split in two: engine, then format |
| **S7** | P4, W3 | `subscriber_holds_producer` and `release_unheld` out | LC, dependencies.rs, deploy.rs, api/state.rs | 200 | S6 |
| **S8** | P4, W3 | `activation` out of the format and the public API; a private hold for connections with starting state; R1 check out; `Wait` types out of contracts | start.rs, additions.rs, event_loop.rs, inputs.rs, compatibility.rs, export.rs, contracts | 600 | S6, S7. Two sittings |
| **S9** | P4, W2, W3 | No build waits for a producer. `requiredForCreation` out | dependencies.rs, additions.rs, realize.rs, deploy.rs, execute.rs, checks.rs | 450 | S7 |
| **S10** | P4, W3, G2 | A start does not wait for the bind to an unbuilt producer, for connections without starting state | dependencies.rs, start.rs, api/state.rs, realize.rs | 350 | S9. The hardest step; see section 7 |
| **S11** | P5, T3 | The refusals that remain through DrasiLib: hosts, supplied objects, `remove_owned_with` | MGT/runtime/apply.rs, hosted.rs, runtime/configuration.rs, record.rs | 400 | stage 1 |
| **S12** | P5, T3 | `RemovalPolicy`, cascade and orphans out of the graph's interface | preview.rs, LC, three query files, about 25 test files | 600 | S11, S9 |
| **S13** | P7, T4, D1 | A connection that does not fit is a wait at the bind, with no failure | CTL/compatibility.rs, completion.rs, realize.rs, LC, api/state.rs, findings.rs | 450 | S10 |
| **S14** | T2, W2 | A slot that does not fit is Pending | compatibility.rs, completion.rs, additions.rs | 200 | S13 |
| **S15** | T1, T2, D2 | Check point 1: a misfit is a finding, not a refusal. `Problem::DoesNotFit` names the part and what it must provide | DEF/compatibility.rs, findings.rs, status.rs | 500 | S13 |
| **S16** | P13, V1, V2, W4 | One function for the list and the check; causes are not passed on | findings.rs, api/state.rs, apply.rs | 500 | S10, S15 |
| **S17** | P8, P9 | The graph retries a failed stop and dispose; a damaged object is replaced at a start or a stop | completion.rs, stop.rs, start.rs, driver.rs | 350 | S4. The model has it already; the header must list it first |
| **S18** | P1, P9 | The two retry paths take the model's path | preview.rs, waits.rs, runtime.rs, stop.rs | 250 | S17 |
| **S19** | P1 | Readers outside the engine use `.state()` | runtime, management, lib_core, instance-host, tests | 500 | S12, S16 |
| **S20** | P1 | One state field; both enums out | engine, LC, model.rs | 800 | S18, S19. Two or three sittings |
| **S21** | P3, G9 | A stop after a failure is `Abort`; a failure kind "lost its place", not retried, listed, ended by a start | launch.rs, completion.rs, LC, status.rs | 250 | S17 |
| **S22** | evidence | Judge the record as a path of a graph; replay | conformance.py, tests | plan 4.8 | all |

**Red first, for each behaviour step** (names are proposals; all through DrasiLib):

- S4: `p4_g2_a_failure_of_a_running_producer_changes_nothing_at_its_subscriber`. With scripted parts this is GREEN today, because the default is off. It is red only with a query and its scheduled source, or with the policy written. Say so in the commit.
- S6, S7: `p4_a_producer_starts_while_its_subscriber_is_not_ready`: hold the subscriber's Start, expect the producer Running. Read whether it is red by default before relying on it.
- S9, S10: `w3_g2_a_subscriber_runs_while_its_producer_cannot_be_built` (`orders` fails its build; `big-orders` is Running). Red today. `w3_a_subscriber_runs_while_its_producer_is_pending` (`KEEPER` on an absent store). Red today.
- S11: `t3_a_host_removes_a_store_that_its_own_component_uses`, `t3_a_removal_under_a_supplied_object_is_accepted`. Red today.
- P5 with S1: `p5_a_removed_producer_drains_and_blocks_its_subscriber`, which checks `StopMode::Drain`. I expect green. It guards S12.
- S13: `p7_a_connection_that_does_not_fit_blocks_the_subscriber_only`, with "no failure on it". Red. `t4_d3_the_wait_ends_when_the_producer_changes`.
- S14: `t2_w2_a_store_that_does_not_fit_leaves_the_component_pending`. Red.
- S15: `t2_a_definition_with_a_misfit_is_accepted`. Red.
- S16: `p13_a_producer_that_is_present_is_no_cause_at_its_subscriber`; `v2_the_answer_of_a_check_is_the_list_after_the_change`.
- S17: `p8_a_failed_stop_is_tried_again_by_the_graph`, `p9_a_start_of_a_damaged_component_builds_a_new_object`. Red.
- S18: `p1_p9_a_retry_goes_from_failed_to_starting`, `p1_p9_a_retry_goes_from_creation_failed_to_creating`, with the state recorder. Red.
- S21: `p3_a_stop_after_a_failure_is_an_abort`. Red.

**How each step shows that it is done:** its tests pass; `rule_tests.py --list --groups …` shows them; `conformance.py` passes with `lifecycle_differences.tsv` empty; `rg` finds no use of the removed name outside `components/legacy`, `docs/` and the four source plugins; the header entry is gone or narrowed; `lib/AGENTS.md` is true.

**Side by side.** No shared file in these pairs:
- S1 with S2 (S2 must leave scripted.rs alone).
- S3 with S4 (different areas; both touch `graph/runtime` tests, so give those to S3).
- S11 with S7, S9 or S10 (management against engine). Not with S15 or S16.
- S5 must not run beside S6 or S8: they share the definition format, the schemas and the corpus. One writer for the three format parts is best. A single format step after S4, S6 and S8 would touch the schemas once.

All engine steps (S4, S6, S7, S9, S10, S13, S14, S17, S18, S20) share `CTL/`. One writer at a time.

**If time is short,** S1, S4, S7, S9, S10, S11, S13 and S16 give the behaviour. S5, S12, S19 and S20 are cleaning.

**For the gate.** These cannot be closed in stage 4 without the data path; add them to the gate's exceptions beside K2: the hold for starting state (1.B), the pause and restart at a late bind (1.C), and the results view of a waiting producer.

## 7. What I could not confirm by reading

1. **S10.** Whether a component that starts before its connection is bound behaves well for every role when the bind comes later. The test with unconnected nodes shows a simple case only. I did not trace the input progress and edge switches (`edge_delivery.rs`, `position_binding.rs`) for a late bind.
2. **Which time limit applies** to a query that starts behind a source that does not run: 30 seconds or 300. I saw both constants, but not which one the query plugin's path takes.
3. **What the scheduled source needs** once propagation is gone. I did not find a use that needs its failure to stop the query. Test: fail each of the two while the other runs.
4. **Why `remove_component` fails** in the two `lifecycle_events.rs` tests: the missing entry or `remove_owned_with`.
5. **Whether `p4_a_producer_starts_while_its_subscriber_is_not_ready` is red today.** With the default, only an open connection holds the producer, and the connection is bound before the start.
6. **`starts_after_subscribers`:** I found no wait at run time. The header says that there is one. A search by name cannot show a wait under another name.
7. **Line numbers marked "about"** come from an earlier read or from the start of a block.
8. **Section 4** is judged mostly from names and doc text.
9. **`cleanup_blockers`.** Whether it can go in stage 4, or protects replay progress until stage 5. I think stage 5.
10. **Whether the four source plugins still pass their tests** when nothing waits for their subscribers. Their container tests do not run by default.
