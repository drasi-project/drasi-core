# The seam between the plumbing and the old data path

Survey for the overhaul, 2026-12-30. Read only: nothing was built or run. Paths are relative to `drasi-core/lib/src/graph/` unless they start with `lib/` or with another folder of `lib/src`. `controller/` means `engine/controller/`.

**The short answer**

1. `lib/spec/graph_flow.qnt` already states the seam. The plumbing tells the flow three things: a change of state (`flowEvent`, l. 197), a change of object (`objectEvent`, l. 207) and that an error ended (`errorEvent`, l. 214). The flow gives the plumbing three things back: "this component has ceased, `stop` may return" (`stopReturnsAfterTheDrain`, l. 284), "fail this component, it lost its place" (`failsForItsError`, l. 253) and "a step of this component failed" (`L::fails`).
2. A graph in which no data flows needs little. `run_node` (`engine/processing.rs:145`) already has a branch that only waits until it is told to stop. Use that branch for every role except Service, mark each connection Bound without a pipe, and let every drain be over at once. States, hooks, updates, waits and removals then still work.
3. Do the cut first and as one switch in the controller. Delete the modules after that, in small steps. Section 5 gives the reasons.

## 1. Module table

How the numbers were made: a script counts lines. "Lines" is without inline test modules (from `#[cfg(test)] mod ...` to the end of the file). Test files are counted apart. The classes are my reading. "Flow lines" of a MIXED file are an estimate from the ranges of its functions, not a count.

Two classes were added to the four asked for:

- **STAGE 1**: the plan already removes it in Stage 1, so it is not part of this cut.
- **ASK**: data-path code for which the plan (5.5) or the models give no answer yet.

### 1.1 Totals for `lib/src/graph` and `graph.rs`

| Class | Files | Lines |
|---|---:|---:|
| PLUMBING | 24 | 6,448 |
| MIXED | 50 | 30,402, of which about 6,700 are flow |
| FLOW | 63 | 27,287 |
| ASK | 12 | 7,010 |
| STAGE 1 | 14 | 4,006 |
| **All, without tests** | **163** | **75,153** |
| Inline tests | | 3,749 |
| Test files | | 34,852 |

So about 34,000 lines of the engine are the old data path without doubt (27,287 and about 6,700), and up to 7,000 more after the ASK group is sorted. About 30,000 lines are plumbing.

### 1.2 The other folders of `lib/src`: all OUTSIDE

52,183 lines, and 32,254 lines of tests.

| Folder | Lines | Test lines | What it uses of the data path |
|---|---:|---:|---|
| `definition` | 15,659 | 8,106 | Much. Pipes, claims at ports, bootstrap edges, recovery requirements, journals, the time merge |
| `management` | 17,852 | 6,301 | `transitions.rs` (1,013 lines) is about recovery domains only. Also `references.rs`, `record.rs`, `change.rs`, `pruning.rs`, `change_source.rs`, `runtime/update_planning.rs` |
| `observability` | 5,765 | 3,697 | `operations.rs` 1197-1252, `handled_branch.rs`, `query_transaction.rs`, `queues.rs`. It is called from the data path; it hardly calls into it |
| `lib_core` | 4,017 | 3,236 | `api/state.rs` 246-250 reads `BindingState`. `ops/metrics_ops.rs` 41 reads query progress |
| `application` | 3,127 | 1,017 | It implements the old contract: `source.rs`, `reaction.rs`, `reaction/starting_state.rs`, `bootstrap.rs`, `constructor.rs` |
| `builder` | 1,955 | 787 | Nothing of the engine. `with_recovery_policy`, `bootstrap` are settings |
| `config` | 1,307 | 980 | Settings only |
| `error`, `status`, `component_graph`, `component_events`, `channels`, `state_stores`, `metrics`, `queries`, `schema`, others | 2,501 | 3,482 | Nothing, or a name in a mapping |
| `test_fixtures`, `test_support` | 0 | 4,648 | Written on the old contract |

### 1.3 Every file of `lib/src/graph`

| Module | Lines | Inline test lines | Class | Of a MIXED file: flow lines (estimate) | What |
|---|---:|---:|---|---:|---|
| `graph.rs` | 497 |  | MIXED | 200 | re-exports only; 51 lines name data-path types |
| `bootstrap.rs` | 188 |  | FLOW |  |  |
| `bootstrap/component.rs` | 421 |  | FLOW |  |  |
| `bootstrap/composite.rs` | 833 |  | FLOW |  |  |
| `bootstrap/handover.rs` | 86 |  | FLOW |  |  |
| `bootstrap/output.rs` | 301 |  | FLOW |  |  |
| `bootstrap/ports.rs` | 550 |  | FLOW |  |  |
| `bootstrap/provider.rs` | 688 |  | FLOW |  |  |
| `bootstrap/relay.rs` | 305 |  | FLOW |  |  |
| `bootstrap/reply.rs` | 276 |  | FLOW |  |  |
| `bootstrap/serve.rs` | 379 |  | FLOW |  |  |
| `bootstrap/session.rs` | 332 |  | FLOW |  |  |
| `bootstrap/snapshot_server.rs` | 91 |  | FLOW |  |  |
| `bootstrap/window.rs` | 292 | 59 | FLOW |  |  |
| `component.rs` | 24 |  | PLUMBING |  |  |
| `component/contract.rs` | 476 |  | MIXED | 300 | data path: every method of the role traits but `Service::run`, and 8 methods of `Component` (section 3) |
| `component/factories.rs` | 48 |  | MIXED | 10 | registers `SourceTimeMergeFactory`, `QueryScheduledSourceFactory`, and the middleware and transaction factories |
| `component/hooks.rs` | 401 |  | MIXED | 140 | seven fields of `StartContext` (section 3) |
| `component/lifecycle.rs` | 1,147 |  | MIXED | 90 | `StateTransfer` and `BootstrapWindowLimits` in `RelationshipPolicy`; `DataAvailability`; `pipe_failure_disposition` |
| `component/lifecycle/model.rs` | 329 | 189 | PLUMBING |  |  |
| `component/owned_state.rs` | 43 |  | PLUMBING |  | listing the state a component owns outside |
| `component/state.rs` | 301 | 95 | MIXED | 30 | the `Admission` backend: a state store inside a QoS journal (l. 179, 219-288) |
| `component/transaction.rs` | 371 |  | ASK |  | state of a transactional step; used only by the transaction model and one read of `delivery.rs:414` |
| `continuous_models.rs` | 63 |  | ASK |  | plan 5.5: to be sorted against C3, C4, C6 |
| `continuous_models/middleware.rs` | 1,208 | 150 | ASK |  | plan 5.5: to be sorted against C3, C4, C6 |
| `continuous_models/middleware_recovery.rs` | 1,022 |  | ASK |  | plan 5.5: to be sorted against C3, C4, C6 |
| `continuous_models/time_merge.rs` | 1,094 |  | FLOW |  | replaced by the join (C5) |
| `continuous_models/time_merge/factory.rs` | 520 |  | FLOW |  | replaced by the join (C5) |
| `continuous_models/time_merge/recovery.rs` | 409 |  | FLOW |  | replaced by the join (C5) |
| `continuous_models/time_merge/storage.rs` | 179 | 117 | FLOW |  | replaced by the join (C5) |
| `continuous_models/transaction.rs` | 1,445 |  | ASK |  | plan 5.5: to be sorted against C3, C4, C6 |
| `control.rs` | 1,004 |  | MIXED | 150 | peer notices and readiness are plumbing; `BootstrapRequest`, `Available`, `Unavailable` are data |
| `delivery.rs` | 807 |  | FLOW |  |  |
| `delivery/retirement.rs` | 127 |  | FLOW |  |  |
| `engine.rs` | 729 | 97 | MIXED | 240 | fields 144, 150, 204, 206, 207; recovery reports and checks 332-425; `NodeWorkBudget` |
| `engine/addition.rs` | 1,234 |  | MIXED | 40 | `connect(edge, provider)` 716-770, `input_merge` |
| `engine/builder.rs` | 941 | 38 | MIXED | 170 | pipe providers 459-640, `feedback_shutdown`, `require_recovery`, `input_merge` |
| `engine/configuration.rs` | 134 |  | PLUMBING |  |  |
| `engine/control.rs` | 165 |  | PLUMBING |  |  |
| `engine/controller.rs` | 108 |  | PLUMBING |  |  |
| `engine/controller/additions.rs` | 464 |  | PLUMBING |  |  |
| `engine/controller/command.rs` | 409 |  | MIXED | 30 | recovery commands 25- |
| `engine/controller/compatibility.rs` | 566 |  | MIXED | 470 | all but `declared_description` 24-67 and the recording of a misfit 523-566 (which Stage 4.4 turns into a wait) |
| `engine/controller/completion.rs` | 673 |  | MIXED | 100 | end of a finite source 345-401, `reclaim_observers`, edge switches 563 |
| `engine/controller/connections.rs` | 237 |  | MIXED | 10 | bootstrap ports given to the peer driver (36) |
| `engine/controller/dependencies.rs` | 629 |  | MIXED | 90 | edge checks and the wait for the resource of a pipe 440-612 |
| `engine/controller/deploy.rs` | 350 |  | MIXED | 60 | `construct_pipe` and `install_pipe` for each edge (131, 211-214) |
| `engine/controller/drain.rs` | 616 |  | MIXED | 470 | all but `pause_for_drain`, `resume_quiescing`, `fail_drain` |
| `engine/controller/event_loop.rs` | 1,111 |  | MIXED | 220 | freeze, starting states, subscriptions, state rebuild, recovery report (240-264, 468-511, 642-662, 723-864) |
| `engine/controller/graph_control.rs` | 523 |  | MIXED | 60 | recovery report and freeze |
| `engine/controller/handle_requests.rs` | 426 |  | MIXED | 50 | the resources of a pipe (97-132) |
| `engine/controller/instance.rs` | 519 |  | MIXED | 140 | 8 of the 20 fields of `Instance`, 8 fields of `InstanceSlot`, `refresh_recovery` |
| `engine/controller/launch.rs` | 1,351 |  | MIXED | 640 | about half of `launch_guarded` (121-1350) |
| `engine/controller/observations.rs` | 368 |  | PLUMBING |  |  |
| `engine/controller/operations.rs` | 307 |  | PLUMBING |  |  |
| `engine/controller/peers.rs` | 150 |  | MIXED | 45 | `materialized_session` in the driver (57-77) |
| `engine/controller/reconcile.rs` | 111 |  | PLUMBING |  |  |
| `engine/controller/reconcile/commit.rs` | 909 |  | MIXED | 300 | unbinding 22-124, journals and positions 312-433, port views 492 |
| `engine/controller/reconcile/execute.rs` | 827 |  | MIXED | 150 | drain of changing edges 229-297, `verify_recovery` 737-760 |
| `engine/controller/reconcile/prepare.rs` | 531 |  | MIXED | 230 | pipe providers 387-434, admission and recovery checks 438-519, `validate_output_bindings` 154-174 |
| `engine/controller/reconcile/preview.rs` | 1,567 |  | MIXED | 400 | recovery participants 288-327, streams, first starting state 1134-1229, `describe` 1387-1567 |
| `engine/controller/reconcile/realize.rs` | 557 |  | MIXED | 90 | edges 425-479, `clear_resolved_incompatibilities` 232-285 |
| `engine/controller/reconcile/report.rs` | 59 |  | PLUMBING |  |  |
| `engine/controller/reconcile/validate.rs` | 129 |  | MIXED | 40 | bootstrap relationships 91-124 |
| `engine/controller/reconcile/waits.rs` | 566 |  | MIXED | 70 | `quiesce` 253-321 |
| `engine/controller/retire.rs` | 134 |  | PLUMBING |  |  |
| `engine/controller/selection.rs` | 41 |  | PLUMBING |  |  |
| `engine/controller/shutdown.rs` | 488 |  | MIXED | 60 | cleanup that waits for an owner of replay positions (19-59), clearing of edges (326-332) |
| `engine/controller/start.rs` | 448 |  | MIXED | 30 | `feedback.resume` 56-66, wait for a retirement 101-107 |
| `engine/controller/states.rs` | 300 |  | MIXED | 30 | `Active.outputs`, `released_sends`, `_admission_activation`, `FeedbackDrain`, `Tasks.pipes` |
| `engine/controller/stop.rs` | 517 |  | MIXED | 30 | edge switches 281, `cleanup_blockers` 359 |
| `engine/controller/wiring.rs` | 419 |  | MIXED | 400 | binding of a pipe; what stays is "this connection is Bound" |
| `engine/edge_delivery.rs` | 1,052 |  | FLOW |  |  |
| `engine/emissions.rs` | 493 |  | FLOW |  |  |
| `engine/error.rs` | 281 |  | MIXED | 30 | `PipeDefinition`, `Pipe`, `Emission`, `Recovery` errors |
| `engine/execution.rs` | 400 |  | PLUMBING |  |  |
| `engine/flow.rs` | 545 |  | FLOW |  | one plumbing-like function, `bind_inputs` (287-312): it goes with `binds_inputs` |
| `engine/identity.rs` | 254 |  | PLUMBING |  |  |
| `engine/input_progress.rs` | 338 | 323 | FLOW |  |  |
| `engine/node.rs` | 366 |  | MIXED | 150 | `recovery_contract`, `query_api`, `output_readers`, `bind_inputs`, `bind_bootstrap`, `observer_delivery` |
| `engine/port_progress.rs` | 1,430 |  | FLOW |  |  |
| `engine/position_binding.rs` | 228 |  | FLOW |  |  |
| `engine/processing.rs` | 611 |  | FLOW |  | `run_node`: the branches for a Service and for "wait until told to stop" stay |
| `engine/reaction_batching.rs` | 773 |  | FLOW |  |  |
| `engine/reaction_delivery.rs` | 240 | 49 | FLOW |  | `publish` (176) also publishes component metadata: that half stays |
| `engine/recovery.rs` | 595 |  | FLOW |  |  |
| `engine/registry.rs` | 382 |  | MIXED | 60 | schema admission, query API and output readers in the publication |
| `engine/resource_tasks.rs` | 597 | 60 | PLUMBING |  |  |
| `engine/resources.rs` | 510 |  | PLUMBING |  |  |
| `engine/retirement.rs` | 193 | 142 | FLOW |  | the freeze of a recovery domain |
| `engine/run.rs` | 154 |  | MIXED | 10 |  |
| `engine/snapshot.rs` | 168 |  | MIXED | 25 | `EdgeSnapshot.pipe` and `.capabilities`, `input_merge`, `recovery_requirements` |
| `engine/specification.rs` | 1,909 |  | MIXED | 110 | factory methods of section 3; `snapshot_bootstrap_producers` 1173-1235; `bootstrap_producers` |
| `engine/state_lane.rs` | 278 |  | FLOW |  |  |
| `engine/topology.rs` | 1,090 |  | MIXED | 190 | `DesiredPipe` 46-62 and 423-545, `TopologyBindings.pipes`, `recovery_requirements` |
| `engine/update_plan.rs` | 355 |  | MIXED | 30 | the starting state in a rebuild plan (149, 201-224) |
| `engine/validation.rs` | 335 |  | MIXED | 200 | `validate_edge_contract` 70-117, `validate_source_progress`, `erase_owned_admission`, `validate_admission` 211-335 |
| `incarnations.rs` | 36 | 25 | FLOW |  |  |
| `inspection.rs` | 834 |  | MIXED | 40 | the profile of a pipe 416-466 |
| `inspection/entities.rs` | 688 |  | MIXED | 150 | `PipeEntity`, `SubscriptionPipeEntity`, 588-690 |
| `inspection/inventory.rs` | 205 |  | PLUMBING |  |  |
| `instance.rs` | 1,072 | 200 | PLUMBING |  |  |
| `instance/components.rs` | 162 |  | MIXED | 12 | `connect`, `input_merge`, `require_recovery` |
| `instance/creation.rs` | 130 |  | PLUMBING |  |  |
| `instance/ops.rs` | 350 |  | MIXED | 8 | `pipeline()` 226 (Stage 1) |
| `output.rs` | 20 |  | ASK |  | reading what a sender put out: snapshots, following, replay. Used by the serving side of bootstrap, `ConstructionContext`, the Host SDK and `test_support/results.rs`; not by the results view |
| `output/bindings.rs` | 553 | 161 | FLOW |  |  |
| `output/catalogue.rs` | 1,062 |  | ASK |  | reading what a sender put out: snapshots, following, replay. Used by the serving side of bootstrap, `ConstructionContext`, the Host SDK and `test_support/results.rs`; not by the results view |
| `output/catalogue/projection.rs` | 198 |  | ASK |  | reading what a sender put out: snapshots, following, replay. Used by the serving side of bootstrap, `ConstructionContext`, the Host SDK and `test_support/results.rs`; not by the results view |
| `output/state_transfer.rs` | 250 |  | FLOW |  |  |
| `output/state_transfer/file.rs` | 262 |  | FLOW |  |  |
| `output/state_transfer/lane.rs` | 469 |  | FLOW |  |  |
| `pipe.rs` | 391 | 35 | FLOW |  |  |
| `pipe/batching.rs` | 91 |  | FLOW |  |  |
| `pipe/bounded.rs` | 600 |  | FLOW |  |  |
| `pipe/broadcast.rs` | 262 | 39 | FLOW |  |  |
| `pipe/feedback.rs` | 205 | 114 | FLOW |  |  |
| `pipe/journal_budget.rs` | 84 |  | FLOW |  |  |
| `pipe/metrics.rs` | 73 |  | FLOW |  |  |
| `pipe/ordered_heap.rs` | 199 |  | STAGE 1 |  |  |
| `pipe/qos.rs` | 442 | 411 | FLOW |  |  |
| `pipe/qos/admission.rs` | 608 | 126 | FLOW |  |  |
| `pipe/qos/channel.rs` | 415 |  | FLOW |  |  |
| `pipe/qos/config.rs` | 237 |  | FLOW |  |  |
| `pipe/qos/endpoint.rs` | 505 |  | FLOW |  |  |
| `pipe/qos/ingress.rs` | 953 |  | FLOW |  |  |
| `pipe/qos/open.rs` | 553 |  | FLOW |  |  |
| `pipe/qos/publish.rs` | 156 | 233 | FLOW |  |  |
| `pipe/qos/recovery.rs` | 127 |  | FLOW |  |  |
| `pipe/qos/replay.rs` | 259 |  | FLOW |  |  |
| `pipe/qos/retirement.rs` | 71 | 74 | FLOW |  |  |
| `pipe/qos/shared.rs` | 729 |  | FLOW |  |  |
| `pipe/qos/state.rs` | 87 |  | FLOW |  |  |
| `pipe/qos/subscriptions.rs` | 192 |  | FLOW |  |  |
| `pipe/ranked.rs` | 482 |  | STAGE 1 |  |  |
| `pipe/retained.rs` | 653 | 53 | FLOW |  |  |
| `pipe/retained_store.rs` | 1,004 | 104 | FLOW |  |  |
| `pipe/shared_storage.rs` | 116 |  | FLOW |  |  |
| `query.rs` | 731 |  | ASK |  | types that the query plugin and the Host SDK use: progress, bootstrap session, source schema |
| `query/api.rs` | 471 |  | ASK |  | types that the query plugin and the Host SDK use: progress, bootstrap session, source schema |
| `query/bootstrap.rs` | 272 |  | ASK |  | types that the query plugin and the Host SDK use: progress, bootstrap session, source schema |
| `query/configuration.rs` | 127 | 101 | STAGE 1 |  |  |
| `query/construction.rs` | 218 |  | STAGE 1 |  |  |
| `query/pipeline.rs` | 820 |  | STAGE 1 |  |  |
| `query/scheduling.rs` | 352 |  | STAGE 1 |  |  |
| `recovery.rs` | 331 |  | FLOW |  |  |
| `recovery/producer_progress.rs` | 852 | 484 | FLOW |  |  |
| `recovery/source_progress.rs` | 1,067 |  | FLOW |  |  |
| `runtime.rs` | 1,054 |  | MIXED | 60 | `GraphQuery`, progress metrics 891-925 |
| `runtime/configuration.rs` | 372 |  | PLUMBING |  | one line names recovery requirements (304) |
| `runtime/events.rs` | 279 | 206 | PLUMBING |  |  |
| `runtime/graph_query.rs` | 122 |  | STAGE 1 |  |  |
| `runtime/graph_query/lifecycle.rs` | 333 |  | STAGE 1 |  |  |
| `runtime/graph_query/update.rs` | 465 |  | STAGE 1 |  |  |
| `runtime/inspection.rs` | 678 |  | MIXED | 60 | `query_api` 276, schema admission 481-508 |
| `runtime/managed.rs` | 217 | 64 | PLUMBING |  |  |
| `runtime/query_assembly.rs` | 47 |  | STAGE 1 |  |  |
| `runtime/query_assembly/batch.rs` | 293 |  | STAGE 1 |  |  |
| `runtime/query_assembly/handles.rs` | 129 |  | STAGE 1 |  |  |
| `runtime/query_assembly/inputs.rs` | 192 |  | STAGE 1 |  |  |
| `runtime/query_assembly/update.rs` | 227 |  | STAGE 1 |  |  |
| `runtime/snapshot.rs` | 125 |  | PLUMBING |  |  |
| `test_clock.rs` | 147 |  | ASK |  | test clock of the query component (plan: a kit tool) |

Test files of `lib/src/graph`, by the module they belong to:

| Module | Test lines |
|---|---:|
| `graph/bootstrap` | 461 |
| `graph/bootstrap/composite` | 684 |
| `graph/component/lifecycle` | 402 |
| `graph/component/transaction` | 349 |
| `graph/control` | 1,407 |
| `graph/delivery` | 2,030 |
| `graph/engine` | 529 |
| `graph/engine/controller` | 1,413 |
| `graph/engine/controller/reconcile` | 2,278 |
| `graph/engine/edge_delivery` | 1,026 |
| `graph/engine/port_progress` | 5,088 |
| `graph/engine/reaction_batching` | 182 |
| `graph/engine/registry` | 246 |
| `graph/engine/specification` | 705 |
| `graph/engine/update_plan` | 308 |
| `graph/output/state_transfer/file` | 276 |
| `graph/output/state_transfer/lane` | 341 |
| `graph/pipe/qos/ingress` | 1,304 |
| `graph/pipe/qos/replay` | 963 |
| `graph/pipe/ranked` | 603 |
| `graph/query` | 3,774 |
| `graph/query/api` | 295 |
| `graph/query/scheduling` | 377 |
| `graph/recovery/source_progress` | 444 |
| `graph/runtime` | 9,367 |
| **Total** | **34,852** |

## 2. The seam

### 2.0 What the new flow offers, in the words of the models

The plumbing needs one call in, at three moments, and gets three answers. This is `follow` in `graph_flow.qnt` (l. 263).

| The plumbing says | Model | The flow does |
|---|---|---|
| The component left Running with a drain | `flowEvent` = "drain" (G4) | `command(c, drain)`, later `finishDrain` |
| It left Running in any other way (failed, paused, aborted) | "stop" (G1) | `command(c, stop)`: it gives back what it read, and its readers get the notice of S1 |
| It is Running and its switch is on | "start" (G1, G3) | `command(c, start)`, then `begin`, `openStreams`, `finishLoad` by itself |
| Its object is gone | `objectEvent` = "gone" (G5) | Its positions are released. Its OUT buffers stay |
| It has a new object, and the data is lost | "new" (G6) | It begins again, as in `restart` (B6, B7) |
| It has a new object or new settings, and the data is kept | `unit_flow.qnt`, UF2, UF4 | Nothing |
| It is Running again after a failure for its error | `errorEvent` = "end" (G9) | `startAgain` |
| A connection was added or removed | `CONNECTIONS` of the model | A reader is added to, or removed from, an OUT port. No model action does this on a graph that lives: see 2.15 |

| The flow says | Model | The plumbing does |
|---|---|---|
| This component has ceased | `stopReturnsAfterTheDrain` | The stop may complete |
| This component lost its place | `errorEvent` = "fail" | Stop with Abort, then Failed, not retried |
| A step returned an error, or a source's `run` returned | `L::fails` for an error; the other is not in a model: see 2.15 | The failure path of today |

**`mcg`'s own action `failure` is not called by the plumbing.** In the joined model a failed component reaches the flow as "stop". `failure` stays a function of the crate for the replay of `mcg` alone. The same holds for `restartProcess` until M1 is joined.

One place in the code can make the call: the point where a component's observed state changes. Today that is not one place (see the numbers 12, 16, 20 and 21). A single function for a change of state is also what Stage 4.5 wants.

### 2.1 Building and binding a connection

| # | Where | What the plumbing needs there | What gives it |
|---:|---|---|---|
| 1 | `controller/wiring.rs:33-194` `construct_pipe` | That a connection can be made | Nothing: it goes away. An OUT port has its buffer from the start |
| 2 | `controller/wiring.rs:238-419` `install_pipe` | `BindingState::Bound` for the edge | Add a reader to the OUT port. The position is taken later, by `begin` or `openStreams` |
| 3 | Callers: `controller/deploy.rs:131, 211-214`, `controller/reconcile/realize.rs:425-479` | The same | The same. `realize.rs` is on the main path. `deploy.rs` is the first start |
| 4 | `PipeGuard` (`engine/flow.rs:19`), passed as `controls` through 14 files of `controller/`: `event_loop`, `handle_requests`, `dependencies`, `deploy`, `drain`, `completion`, `shutdown`, `retire`, `wiring`, and in `reconcile/` `commit`, `execute`, `prepare`, `realize`, `waits` | Nothing. It is a parameter that is passed on | Nothing: it goes away. Until then an empty type keeps the signatures |
| 5 | `engine.rs:150` `providers`; `controller/reconcile/prepare.rs:24-56, 387-434`; `controller/reconcile/commit.rs:335, 478-490`; `controller/dependencies.rs:463-480, 533-537`; `controller/handle_requests.rs:97-132` | Which resources a connection needs, so that it waits for them and they are not deleted | Nothing: a connection has no parts (K2). **The wait for a missing store then belongs to the component or the graph** |
| 6 | `engine/topology.rs:46-62, 310, 423-545, 807-813`; `engine/builder.rs:226, 459-640`; `engine/addition.rs:716-770`; `engine/snapshot.rs:80-93` | The definition of a connection | Its two ends and its policy. `DesiredPipe` can stay as data that nothing reads until step 6 |
| 7 | `controller/states.rs:277` `Tasks.pipes`; `controller/event_loop.rs:256`; `controller/shutdown.rs:107-125` | To wait at shutdown for pipes being built | Nothing: it goes away |

### 2.2 Checks of a connection and of a definition

| # | Where | What the plumbing needs there | What gives it |
|---:|---|---|---|
| 8 | `controller/compatibility.rs:72-331` | That the two ports exist and are of the right kind | The check of ports stays. Claims and relays go away (K2, plan 5.4) |
| 9 | `controller/compatibility.rs:394-516`, `controller/reconcile/validate.rs:91-124`, `engine/builder.rs:642` | That a bootstrap connection fits | A bootstrap provider is a component (B3). What is left is a check of roles |
| 10 | `controller/compatibility.rs:523-566`, `controller/dependencies.rs:521, 603` | To record a connection that does not fit | Stage 4.4: a wait with a finding |
| 11 | `engine/validation.rs:70-117, 211-335` | Nothing after the claims are gone | Nothing: it goes away. `validate_role` (18-68) stays, without its bootstrap ports |

### 2.3 The node loop

| # | Where | What the plumbing needs there | What gives it |
|---:|---|---|---|
| 12 | `controller/launch.rs:1043-1164` `Operation::Process`, `run_node` at 1106 | A task that runs while the component is Running, stops when told, and reports an error or a panic | **The main plug.** The loop of the new engine: `take`, `process` and `create` by the component's calls, `hold`, `recover`, `finishLoad`, `restart` when each is possible, `tick` from the clock |
| 13 | `engine/processing.rs:145` branches Service and BootstrapProvider | `Service::run`; "wait until told to stop" | They stay, and are the whole loop of the still graph |
| 14 | `engine/reaction_delivery.rs:176` `publish`, called from `controller/event_loop.rs:119`, `reconcile/execute.rs:202, 800`, `reconcile/realize.rs:193`, `reconcile/waits.rs:67, 126, 361, 562` | To publish changed component metadata. **Only half of this function is data path** | Keep `registry::publish` (`engine/registry.rs`). The retry status of a reaction: see 2.15 |

### 2.4 Start and starting state

| # | Where | What the plumbing needs there | What gives it |
|---:|---|---|---|
| 15 | `controller/launch.rs:504-558, 667-671` (create) | The parts of a component before it is built | The inputs and bootstrap producers in `ConstructionContext` go away. `binds_inputs` goes away |
| 16 | `controller/launch.rs:742-1042` (start) | `start`, the wait for an update, the check that the descriptor did not change | `command(start)` after the hook, then `begin`, `openStreams`, `finishLoad`. The new object flag gives `restart` |
| 17 | In that range: `peers.reset_ready` 169, `start_subscriber` 174-183, port view 184 and 875-881, journals 196-213 and 855-869, `bind_bootstrap` 842, bootstrap cuts 870-872 and 915-919, incarnations 882-891 | Nothing | Nothing: they go away. Epochs and numbers are state of the flow (A6) |
| 18 | `controller/launch.rs:892-909` fills seven fields of `StartContext` | Nothing | Nothing: the call sites page has `start()` without arguments |
| 19 | `controller/peers.rs:57-77`, `controller/connections.rs:36`, `control.rs:81` `BootstrapRequest` | Nothing | `openStreams`; the component gives its state (`present_state`) or its records (`provide`) |

### 2.5 Stopping and draining

| # | Where | What the plumbing needs there | What gives it |
|---:|---|---|---|
| 20 | `controller/drain.rs:20-116` `begin_drain`, `:285-581` `advance_drains` | To know that a component's drain is over | `command(drain)`, then `finishDrain`. **Each component drains by itself.** The order from producer to subscriber, the wait for each edge (450-556) and the feedback phase (318-406) go away |
| 21 | `controller/launch.rs:1166-1263` (stop, dispose) | The `stop` hook with its mode | "stop" or "drain" before it, and the wait for "ceased" |
| 22 | `controller/drain.rs:161-181` `release_blocked_sends`, `:414-430` stalled observers; `controller/states.rs:125` `released_sends`; `controller/completion.rs` `reclaim_observers` | To end a stop although a send is blocked | Nothing: a sender never waits (S3) |
| 23 | `controller/stop.rs:281`, `controller/completion.rs:408, 563-564` (`switch_subscriber`, `release_failed_subscriber`) | Nothing | "stop": the readers get the notice of S1. No edge is switched |
| 24 | `controller/reconcile/execute.rs:229-297` | To drain a connection before it changes | Nothing for a connection. A component whose inputs change is drained as in 20 |
| 25 | `controller/reconcile/waits.rs:253-321` `quiesce`, `controller/start.rs:56-66` | A pause for tests; to end a feedback drain | Not needed |

Today the controller waits for the drain and then calls the hook `stop`. In the model the graph calls `stop` with Drain and the hook *returns* when the drain is over (G4). See 2.15.

### 2.6 Changes, updates and new objects

| # | Where | What the plumbing needs there | What gives it |
|---:|---|---|---|
| 26 | `controller/reconcile/commit.rs:22-124` `unbind_retiring`, `restore_unbound` | The producer can be removed | "gone" (G5). Plan, slice G |
| 27 | `controller/reconcile/commit.rs:312-433, 492, 503-526, 836-848` | To remove a connection, and to hand the edges of an old object to the new one | Remove a reader. Nothing is handed over: the edges are not in the object. Kept data: nothing. Lost data: "new" |
| 28 | `controller/instance.rs:43-70` | An object, its flags, its updates | 8 of the 20 fields of `Instance` go: `sequences`, `incarnations`, `inputs`, `reaction_batch`, `input_progress`, `outputs`, `bootstrap`, `rejoins_inputs` |
| 29 | `controller/reconcile/preview.rs:793-876, 1000-1229, 1392-1567` | Which components a change rebuilds | A component is rebuilt because of its own settings or parts. Rebuilds because a stream, a pipe or an `input_merge` changed go away. A first starting state (1134-1229): `begin` finds it out |
| 30 | `controller/reconcile/prepare.rs:154-174, 438-519`, `controller/reconcile/execute.rs:168, 300, 618, 737-760` | Nothing | Nothing: checks of output bindings, admission and recovery contracts |
| 31 | `management/runtime/update_planning.rs:142, 981, 1153, 1319-1331, 1505-1530, 1628, 1879-1892`; `controller/event_loop.rs:642-662`; `engine/update_plan.rs:149, 201-224` | To know if a rebuilt component, and then its readers, begins again | The component's answer (`loses`, UF2) and then "new". The readers restart by themselves (B7): **the cascade of rebuilds to readers (`cascade_rebuilds`, 1265) has no reason left that comes from the data** |

### 2.7 Recovery and recovery domains

| # | Where | What the plumbing needs there | What gives it |
|---:|---|---|---|
| 32 | `engine.rs:332-425`, `engine/recovery.rs`, `controller/launch.rs:163-167, 761-829, 982-1024`, `engine/topology.rs:878-889`, `engine/builder.rs:867` | Nothing | Nothing: a graph is a memory graph or a logged graph, as a whole |
| 33 | `controller/event_loop.rs:240-264, 511`, `controller/graph_control.rs`, `controller/command.rs`, `engine/retirement.rs`, `management/transitions.rs:120-420`, `management/runtime/driver.rs:67, 176, 376, 504`, `controller/start.rs:101-107` | To delete state that is still needed only with a clear yes | Not covered: ask (2.15, question 2) |
| 34 | `controller/event_loop.rs:723-864` `Subscriptions`, `PrepareStateRebuild`, `RecoveryReport` | Nothing | Nothing: they go away |

### 2.8 Pruning, owner records, cleanup

| # | Where | What the plumbing needs there | What gives it |
|---:|---|---|---|
| 35 | `management/pruning.rs:239-241, 679-700` (`holds_unread_admission`, `holds_unconfirmed_deliveries`) | Not to erase accepted data of a component that is gone | A memory graph has none. In a logged graph the store of the graph must answer this: Stage 7 |
| 36 | `controller/shutdown.rs:19-59` `cleanup_blockers`, `controller/stop.rs:359` | The order of disposal between an owner of positions and its users | Nothing: positions are not in objects |
| 37 | `controller/launch.rs:1204-1246` `erase_owned_admission` | To erase the data of a deleted component | "gone", and in a logged graph an erase in the line of writes |

### 2.9 Inspection, status, metrics

| # | Where | What the plumbing needs there | What gives it |
|---:|---|---|---|
| 38 | `inspection.rs:416-466`, `inspection/entities.rs:226-351, 588-690` | To show a connection | Its two ends, its `BindingState`, its failure. A new view: the buffer of an OUT port and each reader's position |
| 39 | `runtime.rs:891-925`, `runtime/inspection.rs:276, 481-508`, `engine/registry.rs:223-316` | Progress of a query, its schema | The query component's own matter |
| 40 | `DataAvailability`, in `controller/stop.rs:55`, `controller/completion.rs:345-446`, `controller/event_loop.rs:1016` | "This finite source has ended" | Not covered: ask (2.15, question 1) |
| 41 | `observability/operations.rs:1197-1252`, `observability/handled_branch.rs` | Nothing: the calls go from the data path to it | The new loop calls it |

### 2.10 Application source, reaction and results view

| # | Where | What is needed there | What gives it |
|---:|---|---|---|
| 42 | `application/source.rs:285-330` (`admission`, `next`), `application/constructor.rs:134, 391` | A handle that a program sends with | `create`. `run` takes from the handle's queue and pushes. The durable form (`SourceAdmission`) goes away |
| 43 | `application/reaction.rs:450-628`, `application/reaction/starting_state.rs`, `application/bootstrap.rs` | The starting state, then the changes | `openStreams`, `process`. `observer_delivery` goes away |
| 44 | `application/results.rs` | It is an application reaction on a query | As 43. It does not touch the engine |

### 2.11 Built-in components

| # | Where | What gives it |
|---:|---|---|
| 45 | `component/factories.rs`: the time merge, `QueryScheduledSource` | Nothing: the join (C5) and Stage 1 |
| 46 | The topology source, `management/change_source.rs` (configuration changes) | `create`. They stay and move to `run` |
| 47 | `continuous_models/middleware*`, `continuous_models/transaction.rs` | Not covered: plan 5.5 sorts them |

### 2.12 The definition and its compiler

| # | Where | What gives it |
|---:|---|---|
| 48 | `definition/compile/inputs.rs` (1,849 lines, the pipe of an input and its settings, journals 777-861), `definition/compile/slots.rs:179-353, 676-702`, `definition/compile/isolation.rs:191-221, 409`, `definition/compile/recovery.rs` (all 197 lines), `definition/compile.rs:713-737, 2038-2140` | Nothing: K2 and the choice of a memory or a logged graph |
| 49 | `definition/compatibility.rs:785-799, 1182-1500` (check point 1) | Nothing: claims at a port go away |
| 50 | `definition/export.rs:703-868, 1053-1122`, `definition/settings.rs:181-264`, `management/references.rs:384-440, 692-817`, `management/record.rs:481-558`, `management/change.rs:327, 475, 550, 803-816` | Nothing. **This is the written form of a definition and the stored record**, so it changes for users |

### 2.13 Peer notices

| # | Where | What gives it |
|---:|---|---|
| 51 | `control.rs`, `ready`, `not_ready`, custom messages | Plumbing. It stays. The two notices `Available` and `Unavailable` are the old form of S1 |

### 2.14 Every line outside FLOW that names a data-path type

A script made this list: the public types of the FLOW and STAGE 1 files, searched in all other files, without `graph.rs`. 72 files, 412 lines. It does not see calls of methods, so it is a lower bound. A type name that another module also has can give a false line.

| File | Lines that name one | Types (Stage 1 names in brackets) | Line numbers |
|---|---:|---|---|
| `application/constructor.rs` | 5 | QosChannel, SourceAdmission | 30, 31, 134, 385, 391 |
| `application/reaction.rs` | 3 | BootstrapPorts | 35, 176, 465 |
| `application/reaction/starting_state.rs` | 2 | PipeBootstrapProvider | 20, 89 |
| `application/source.rs` | 8 | ComponentRecovery, SourceAdmission | 9, 11, 43, 117, 222, 224, 226, 285 |
| `definition/compatibility.rs` | 3 | SourceTimeMergeStorage, PipeProvider, RecoveryGuarantee | 798, 1258, 2073 |
| `definition/compile.rs` | 12 | QosChannelDefinition, InputMergePolicy, RecoveryRequirement, RecoveryScope, RecoveryGuarantee [QUERY_SCHEDULED_KIND] | 80, 737, 2040, 2042, 2090, 2093, 2094, 2100, 2101, 2103, 2105, 2107 |
| `definition/compile/generated.rs` | 3 | InputMergePolicy [QueryScheduledSourceFactory, QUERY_SCHEDULED_HELPER] | 25, 110, 228 |
| `definition/compile/inputs.rs` | 10 | StateTransfer, SubscriptionStart, ByteBoundedPipeConfig, BroadcastLagPolicy, QosChannelDefinition, RetainedPipeConfig | 763, 946, 951, 1104, 1146, 1181, 1399, 1411, 1773, 1798 |
| `definition/compile/recovery.rs` | 2 | RetentionPolicy, ReplayGapPolicy | 175, 178 |
| `definition/compile/slots.rs` | 3 | QosChannelDefinition, SourceTimeMergeStorage | 282, 701, 702 |
| `definition/export.rs` | 33 | StateTransfer, SubscriptionStart, InputMergePolicy, BroadcastLagPolicy, QosPipeConfig, RecoveryRequirement, RecoveryScope, RecoveryGuarantee, RetentionPolicy, ReplayGapPolicy | 33, 34, 711, 712, 1132, 1133, 1188, 1214, 1215, 1217, 1218, 1220, 1221, 1224, ... |
| `definition/settings.rs` | 1 | StateTransfer | 264 |
| `graph/component/contract.rs` | 7 | ComponentRecovery, BootstrapPorts, SourceProgressReader, SourceAdmission, QuerySourceProgress, OutputBindings | 75, 76, 138, 287, 293, 300, 337 |
| `graph/component/factories.rs` | 3 | SourceTimeMergeFactory [QueryScheduledSourceFactory] | 18, 33, 36 |
| `graph/component/hooks.rs` | 7 | OutputBindings, RetainedInputs | 67, 68, 137, 168, 176, 180, 188 |
| `graph/component/lifecycle.rs` | 4 | WindowGap, DeliveryError, StateTransfer | 321, 342, 1057, 1078 |
| `graph/component/state.rs` | 3 | QosChannel | 23, 179, 219 |
| `graph/continuous_models/middleware.rs` | 15 | QueryMiddlewareResource, QuerySourceProgress, QuerySourceProgressResource, ComponentRecovery, OutputBindings | 44, 45, 260, 367, 460, 609, 613, 621, 714, 945, 962, 1092, 1120, 1136, ... |
| `graph/continuous_models/middleware_recovery.rs` | 22 | GraphInputProgress, QueryInputOwner, INPUT_OWNER_PREFIX, OutputBindings, OutputBindingState, CHECKPOINT, INPUT_TRANSPORT_PREFIX, QuerySourceProgress | 33, 87, 103, 159, 166, 266, 352, 353, 546, 554, 568, 589, 613, 635, ... |
| `graph/continuous_models/transaction.rs` | 12 | QuerySourceProgress, ComponentRecovery, OutputBindings, BootstrapPorts, QuerySourceProgressResource | 545, 572, 659, 837, 839, 912, 998, 1022, 1035, 1075, 1198, 1390 |
| `graph/engine.rs` | 20 | RecoveryFreeze, EnvelopeReceiver, EnvelopeSender, InputMergePolicy, PipeControl, PipeProvider, SendFailure, Activity, RetirementState, Switches, PortView, RecoveryRequirement, RecoveryPathReport, NodeWorkBudget | 52, 90, 91, 92, 94, 144, 150, 204, 206, 207, 336, 337, 344, 345, ... |
| `graph/engine/addition.rs` | 3 | InputMergePolicy, PipeProvider | 279, 321, 719 |
| `graph/engine/builder.rs` | 8 | PipeProvider, RecoveryRequirement, InputMergePolicy, Activity | 36, 39, 55, 97, 111, 226, 806, 953 |
| `graph/engine/controller.rs` | 2 | Incoming, Outgoing, PipeGuard | 37, 38 |
| `graph/engine/controller/command.rs` | 3 | RecoveryFreeze, RecoveryRequirement, RecoveryPathReport | 25, 154, 155 |
| `graph/engine/controller/compatibility.rs` | 2 | StateLane | 96, 485 |
| `graph/engine/controller/completion.rs` | 1 | PipeGuard | 27 |
| `graph/engine/controller/dependencies.rs` | 3 | PipeGuard [QueryDeclaration] | 187, 379, 443 |
| `graph/engine/controller/deploy.rs` | 3 | PipeGuard | 26, 42, 131 |
| `graph/engine/controller/drain.rs` | 2 | PipeGuard | 288, 588 |
| `graph/engine/controller/event_loop.rs` | 2 | PipeGuard, RecoveryFreeze | 163, 261 |
| `graph/engine/controller/graph_control.rs` | 3 | RecoveryFreeze, RecoveryRequirement, RecoveryPathReport | 152, 168, 169 |
| `graph/engine/controller/handle_requests.rs` | 3 | PipeGuard | 292, 354, 404 |
| `graph/engine/controller/instance.rs` | 12 | ComponentRecovery, ReactionDeliveryStatus, Incoming, ReactionBatchState, InputProgress, Outgoing, BootstrapPorts | 34, 42, 52, 53, 54, 55, 56, 78, 137, 154, 224, 386 |
| `graph/engine/controller/launch.rs` | 11 | ReachedChannels, QosChannel, InputProgress, RetainedInputs, RecoveryValidationError, RecoveryIssue, RecoveryParticipant, RecoveryIncompatibility, NodeWorkBudget, SourceRouting | 192, 196, 206, 817, 896, 1013, 1015, 1016, 1020, 1104, 1113 |
| `graph/engine/controller/peers.rs` | 1 | BootstrapPorts | 24 |
| `graph/engine/controller/reconcile.rs` | 1 | PipeProvider | 23 |
| `graph/engine/controller/reconcile/commit.rs` | 6 | PipeControl, Outgoing, Incoming, PipeGuard, QosChannel | 25, 26, 27, 37, 129, 509 |
| `graph/engine/controller/reconcile/execute.rs` | 3 | PipeGuard | 28, 113, 767 |
| `graph/engine/controller/reconcile/prepare.rs` | 5 | PipeProvider, PipeGuard, ComponentRecovery | 24, 37, 75, 393, 502 |
| `graph/engine/controller/reconcile/realize.rs` | 3 | PipeGuard | 24, 129, 293 |
| `graph/engine/controller/reconcile/waits.rs` | 10 | PipeGuard | 22, 40, 75, 137, 168, 210, 256, 327, 451, 531 |
| `graph/engine/controller/retire.rs` | 1 | PipeGuard | 126 |
| `graph/engine/controller/shutdown.rs` | 1 | PipeGuard | 202 |
| `graph/engine/controller/states.rs` | 2 | AdmissionActivation, FlowProgress | 121, 129 |
| `graph/engine/controller/wiring.rs` | 16 | PipeControl, Outgoing, Incoming, ProducerBoundary, PipeGuard, FlowProgress, EdgeDelivery, StateLane, ProcessingRecovery, BootstrapOutputEdge, BootstrapInputEdge | 20, 21, 22, 42, 73, 128, 138, 140, 165, 240, 253, 258, 272, 334, ... |
| `graph/engine/error.rs` | 2 | RecoveryValidationError, SendFailure | 110, 254 |
| `graph/engine/node.rs` | 6 | ComponentRecovery, ProcessingRecovery, BootstrapPorts | 100, 105, 121, 125, 133, 304 |
| `graph/engine/snapshot.rs` | 2 | InputMergePolicy, RecoveryRequirement | 74, 93 |
| `graph/engine/specification.rs` | 3 | StateLane [QueryAuthoring] | 926, 1183, 1185 |
| `graph/engine/topology.rs` | 11 | ByteBoundedPipeConfig, BroadcastLagPolicy, RetainedPipeConfig, QosPipeConfig, RankedInputPipeConfig, InputMergePolicy, RecoveryRequirement, PipeProvider, BoundedPipeConfig, BroadcastPipeConfig | 50, 53, 55, 56, 57, 85, 116, 310, 480, 482, 489 |
| `graph/engine/validation.rs` | 4 | QosChannel, SourceAdmission, ReplayGapPolicy | 249, 258, 321, 325 |
| `graph/inspection/entities.rs` | 1 | PipeProvider | 24 |
| `graph/instance/components.rs` | 3 | PipeProvider, InputMergePolicy, RecoveryRequirement | 114, 134, 149 |
| `graph/instance/ops.rs` | 2 | [PipelineBuilder] | 226, 228 |
| `graph/output/catalogue.rs` | 9 | CurrentStateOptions, SnapshotBatchLimits, StateTransfer, FileTransfer, SnapshotBatches | 670, 680, 713, 746, 759, 760, 770, 882, 886 |
| `graph/output/catalogue/projection.rs` | 3 | SnapshotBatchLimits | 127, 156, 187 |
| `graph/query.rs` | 20 | QueryMiddlewareResource, QuerySourceProgressResource [QueryConstructor, QUERY_DECLARATION_FIELD, QueryDeclaration, QuerySchedulingResource, QueryAuthoring, QueryConstruction] | 44, 45, 238, 257, 269, 296, 313, 322, 350, 403, 461, 478, 542, 550, ... |
| `graph/query/api.rs` | 3 | QuerySourceProgress | 27, 40, 237 |
| `graph/query/bootstrap.rs` | 1 | SourceProgressReader | 157 |
| `graph/runtime.rs` | 4 | [GraphQuery, QUERY_DECLARATION_FIELD] | 32, 396, 869, 878 |
| `graph/runtime/inspection.rs` | 3 | [QUERY_SCHEDULED_KIND, QUERY_DECLARATION_FIELD, PipelineBuilder] | 138, 263, 337 |
| `graph/runtime/managed.rs` | 1 | [QueryFactoryNotRegistered] | 41 |
| `management/change.rs` | 6 | InputMergePolicy, RecoveryRequirement | 60, 551, 552, 804, 805, 810 |
| `management/findings.rs` | 1 | [QUERY_SCHEDULED_KIND] | 127 |
| `management/pruning.rs` | 1 | [QUERY_SCHEDULED_HELPER] | 277 |
| `management/references.rs` | 21 | RetentionPolicy, ReplayGapPolicy, BroadcastLagPolicy, SubscriptionStart, StateTransfer | 391, 393, 394, 398, 400, 401, 405, 407, 408, 412, 414, 415, 417, 418, ... |
| `management/runtime.rs` | 1 | [QuerySchedulingResource] | 312 |
| `management/runtime/apply.rs` | 1 | [QueryScheduledSourceFactory] | 614 |
| `management/runtime/prepare.rs` | 3 | [QUERY_DECLARATION_FIELD, PipelineBuilder, QueryFactoryNotRegistered] | 738, 770, 900 |
| `management/transitions.rs` | 12 | RecoveryFreeze, QosRetirement, DeliveryRetirement, DeliveryReactionResource, ProcessingRecovery, QosChannel, QuerySourceProgressResource, QueryMiddlewareResource, InputMergePolicy | 121, 123, 125, 177, 244, 245, 263, 270, 291, 308, 392, 757 |
| `observability/operations.rs` | 3 | EnqueueReceipt, SendFailure, AcceptanceState | 1217, 1218, 1228 |

### 2.15 Not covered by the models, or only partly

1. **A source that ends.** `Source::next` can return "no more", and then `DataAvailability::Exhausted` is set and the subscribers end (`controller/completion.rs:345-401`). With `run`, a source can return without an error. No model says what this is. My reading: it stays Running and creates nothing more, which needs no code.
2. **To retire state** (33). Today the graph freezes a set of components and stores before it deletes their state. In the models a removed component has its state erased (Dispose with Erase). I found no rule for a warning about data that is not yet processed.
3. **To add and remove a reader on a living graph.** `mcg` has a fixed set of connections, and `graph_flow` has it too. The rules say what happens (a new reader starts; G5, D-rules), but the crate needs two functions that are no action of the model.
4. **When the hook `stop` is called.** Before the drain (the model) or after it (the code). A component with the hook "close the client" needs the hook after the drain. Decide this once, with the contract.
5. **A reaction that fails on one record.** Today it retries in place, with a wait that grows, and can skip a record (`engine/reaction_batching.rs`, `engine/reaction_delivery.rs:56-110`). In the model a failed step fails the component and the plumbing retries by starting it again, at most five times.
6. **The set of readers and the switch in the API.** The switch (F1 to F3) is new for the host. No plumbing code has it.
7. **Pause.** In `graph_flow` a pause ends the processing at once. Today's in-place update (`processing_paused`) drains first. The header names this as abstracted away.

## 3. The two sides of the component contract

### 3.1 `Component` (`component/contract.rs`)

| Side | Methods |
|---|---|
| Plumbing | `descriptor`, `description`, `configuration`, `claims` (the claims of a component and its slots; the claims at ports go), `bind_control`, `control_handler`, `requires_readiness_confirmation`, `worker_failures`, the six hooks `initialize`, `start`, `pause`, `resume`, `stop`, `dispose`, and `management`, `management_mut` with `ComponentManagement` (`assess`, `apply`, `live_assessor`) |
| Data path | `recovery_contract`, `query_api`, `source_schema_reader`, `output_readers`, `binds_inputs`, `bind_inputs`, `bind_bootstrap`, `bind_test_support` |

### 3.2 The role traits

| Trait | Plumbing | Data path |
|---|---|---|
| `Service` | `run` | |
| `Source` | | `next`, `admission`, `recovery_progress`, `recovery_reader` |
| `ContinuousModel` | | `transform`, `continue_transform`, `has_pending_emissions`, `wakeup_source`, `on_wakeup`, `processing_context`, `observes_input`, `bind_output_destinations`, `delivery_completed` |
| `Reaction` | | `handle`, `handle_batch`, `batching`, `completion`, `observer_delivery`, `snapshot_reader`, `observes_handled_branch_latency` |
| `BootstrapProvider` | The trait is empty | |

A component can leave out nearly all of them: `lib/tests/support/scripted.rs` writes only `next`, `transform` and `handle` (l. 713-730).

### 3.3 Data-path methods that the controller itself calls, outside the node loop

`recovery_contract`, `admission`, `recovery_progress`, `wakeup_source` (`engine/node.rs:100-136`); `completion` (195); `query_api` (138); `source_schema_reader` (149); `output_readers` (160); `binds_inputs`, `bind_inputs` (211-233); `bind_bootstrap` (304); `observer_delivery` (360); `bind_output_destinations` (`controller/launch.rs:923-935`). These 13 are why a still graph needs changes in the controller and not only in `run_node`.

### 3.4 The contexts (`component/hooks.rs`)

The contexts of `initialize`, `pause`, `resume`, `stop`, `dispose` and `apply` are plumbing. `StartContext` carries seven data-path fields: `unconnected_inputs`, `state_subscribers`, `rebuild_destinations`, `retained_inputs`, `output_sequence_floors`, `output_incarnations`, `persistent_connections`. One of them is not optional: a volatile source reads `output_incarnation` in `start` (`application/source.rs:251`, `management/change_source.rs:311`). While old sources exist, the still graph must give a number there.

### 3.5 `ComponentFactory` and `ConstructionContext` (`engine/specification.rs:916-1126, 1271-1480`)

| Side | `ComponentFactory` |
|---|---|
| Plumbing | `descriptor`, `configuration_json_schema`, `dependency_slots`, `specification_from_config`, `live_update_modes`, `validate_update_plan`, `declare`, `validate`, `validate_resources`, `validate_scope`, `create`, `owned_state`, `kind_capabilities` |
| Data path | `binds_inputs`, `supports_state_reconstruction`, `transactional_step`, `pairs_with_source`, `query_authoring` and `query_read_ports` (Stage 1) |
| Description of data (stays in some form, C3, C4) | `port_formats`, `primary_ports`, `record_namespace`, `record_schemas` |

`ConstructionContext`: `input_bindings`, `bootstrap_producers`, `has_data_inputs` and `output_catalogue` are data path. The rest is plumbing.

## 4. The tests

### 4.1 How they were counted

A script finds each `#[test]` and `#[tokio::test]` (2,022 found; a search for the attribute gives 2,024). It reads the body of the test and of the functions in the same file that the test calls. Then:

- **D**: data moves. The text sends, receives or reads a record or a result.
- **A**: no data, but it names a part of the data path or of a query (pipe, journal, bootstrap, recovery, query).
- **P**: neither.

This is a search for words, not a run. A test in D can need data only to notice that something runs. A test in A can live on: the scripted programs are in A only because their YAML says `bootstrap: none`.

| | Tests | D | A | P |
|---|---:|---:|---:|---:|
| `lib/tests` | 901 | 453 | 277 | 171 |
| `lib/src` | 1,121 | 358 | 352 | 411 |

### 4.2 The programs of `lib/tests`

| Program | Lines | Tests | D | A | P | Helper components |
|---|---:|---:|---:|---:|---:|---|
| `graph` | 9,885 | 96 | 31 | 38 | 27 | Own types in 9 files; `feed.rs`/`graph_fixtures.rs` in 8; the query plugin in 3 |
| `handled-branch-ownership` (a crate of its own) | 1,498 | 21 | 10 | 0 | 11 | Its own; only `drasi-contracts` |
| `handled_branch_latency.rs` | 616 | 4 | 4 | 0 | 0 | `graph_fixtures.rs`, own |
| `lifecycle` | 5,095 | 51 | 25 | 15 | 11 | Own types in 7 of 8 files; `graph_fixtures.rs` in 4; the query plugin in 2 |
| `management` | 15,935 | 203 | 37 | 115 | 51 | `scripted.rs` in 4; own in 13; the query plugin or the Host SDK in 13 |
| `observability` | 3,617 | 39 | 13 | 17 | 9 | Own in 4; `graph_fixtures.rs` in 4; the query plugin in 3 |
| `pipes` | 8,175 | 96 | 77 | 19 | 0 | `graph_fixtures.rs` in 7; own in 6; the query plugin in 2 |
| `queries` | 10,323 | 98 | 81 | 5 | 12 | The query plugin in 16; `results.rs` in 10; `components/testing` in 1 |
| `reconciliation` | 12,180 | 96 | 39 | 9 | 48 | Own in 6; `graph_fixtures.rs` in 4 |
| `recovery` | 6,191 | 67 | 29 | 38 | 0 | Own in 5; the query plugin in 4 |
| `telemetry_scope.rs` | 291 | 1 | 0 | 0 | 1 | `graph_fixtures.rs`, own |
| `transactions` | 12,111 | 129 | 107 | 21 | 1 | Own in 8; `lib` test support in 5; the query plugin in 6; `persistent_faults.rs` in 2 |
| `support`, `fixtures` | 3,692 | 0 | | | | |

### 4.3 What lives on `scripted.rs` alone

No whole program does. In `management`:

| File | Tests | On scripted components |
|---|---:|---:|
| `drasilib_unit.rs` | 26 | 26 |
| `larger_graphs.rs` | 22 | 22 |
| `isolated_scope.rs` | 5 | 5 |
| `drasilib_api.rs` | 58 | 36; the other 22 build a real query |

These **89 tests** are the safety net of the cut. They use only the public API of DrasiLib. `isolated_scope.rs` also imports the Host SDK (l. 74-80), so its 5 tests need a small change first.

### 4.4 What can live through the cut

- `lib/tests`: about **250 of 901** (171 in P and the 89 scripted, of which 8 are in both). 74 of the P tests are in files that also import the Host SDK or the query plugin, so those files must be split first. 73 more define their own components against the old traits, and compile as long as `next`, `transform` and `handle` exist.
- `lib/src`: the 411 in P, and most of the A tests in `definition`, `config`, `builder` and `lib_core`, which only read settings. About 210 tests are inside FLOW modules and die with them.

**The dev-dependencies of `drasi-lib` are a hard limit.** `lib/Cargo.toml:124-125` pulls in `drasi-host-sdk` and the query plugin. The Host SDK names data-path types on 317 lines. The first public data-path type that goes breaks the Host SDK, and then *no* test of `lib/tests` or `lib/src` compiles, also the scripted ones. So the two dev-dependencies must go before the first type does. 50 test files and 2 support files use them. Doc examples in `builder.rs` and `builder/query.rs` use them too.

### 4.5 Every file of `lib/tests`

| File of `lib/tests` | Tests | D | A | P |
|---|---:|---:|---:|---:|
| `graph/codec.rs` | 4 | 2 | 0 | 2 |
| `graph/component_description.rs` | 12 | 1 | 11 | 0 |
| `graph/component_graph_conformance.rs` | 2 | 0 | 2 | 0 |
| `graph/component_identity.rs` | 4 | 1 | 0 | 3 |
| `graph/contracts.rs` | 21 | 10 | 2 | 9 |
| `graph/foundation_matrix.rs` | 2 | 0 | 2 | 0 |
| `graph/foundations.rs` | 9 | 4 | 4 | 1 |
| `graph/graph_codec.rs` | 4 | 4 | 0 | 0 |
| `graph/graph_dataflow.rs` | 4 | 0 | 1 | 3 |
| `graph/graph_entities.rs` | 20 | 6 | 7 | 7 |
| `graph/inspection.rs` | 3 | 0 | 3 | 0 |
| `graph/port_formats.rs` | 7 | 3 | 2 | 2 |
| `graph/topology.rs` | 4 | 0 | 4 | 0 |
| `handled-branch-ownership/tests` | 21 | 10 | 0 | 11 |
| `handled_branch_latency.rs` | 4 | 4 | 0 | 0 |
| `lifecycle/application_reaction_lifecycle.rs` | 3 | 2 | 1 | 0 |
| `lifecycle/component_object_lifecycle.rs` | 7 | 0 | 0 | 7 |
| `lifecycle/failure_policy.rs` | 2 | 2 | 0 | 0 |
| `lifecycle/graceful_stop.rs` | 4 | 4 | 0 | 0 |
| `lifecycle/runtime_lifecycle.rs` | 29 | 15 | 13 | 1 |
| `lifecycle/task_execution.rs` | 4 | 0 | 1 | 3 |
| `lifecycle/worker_failures.rs` | 2 | 2 | 0 | 0 |
| `management/apply_definition.rs` | 17 | 0 | 4 | 13 |
| `management/component_api_parity.rs` | 2 | 1 | 1 | 0 |
| `management/component_creation_identity.rs` | 10 | 1 | 2 | 7 |
| `management/configuration_batch_identity.rs` | 6 | 0 | 1 | 5 |
| `management/configuration_changes.rs` | 1 | 1 | 0 | 0 |
| `management/configuration_graph_wiring.rs` | 2 | 2 | 0 | 0 |
| `management/configuration_snapshot.rs` | 6 | 0 | 1 | 5 |
| `management/definition_compile.rs` | 4 | 2 | 2 | 0 |
| `management/drasilib_api.rs` | 58 | 10 | 44 | 4 |
| `management/drasilib_unit.rs` | 26 | 0 | 26 | 0 |
| `management/host_components.rs` | 9 | 0 | 6 | 3 |
| `management/instance.rs` | 11 | 9 | 2 | 0 |
| `management/isolated_scope.rs` | 5 | 1 | 0 | 4 |
| `management/larger_graphs.rs` | 22 | 0 | 22 | 0 |
| `management/managed_identity.rs` | 2 | 0 | 0 | 2 |
| `management/managed_identity` | 6 | 5 | 1 | 0 |
| `management/public_component_selectors.rs` | 3 | 0 | 3 | 0 |
| `management/reconciliation_order.rs` | 7 | 2 | 0 | 5 |
| `management/reconstruction_definitions.rs` | 3 | 0 | 0 | 3 |
| `management/reset.rs` | 3 | 3 | 0 | 0 |
| `observability/asynchronous_observability.rs` | 3 | 1 | 2 | 0 |
| `observability/execution_context.rs` | 5 | 3 | 2 | 0 |
| `observability/graph_observability.rs` | 16 | 3 | 12 | 1 |
| `observability/metrics_e2e.rs` | 4 | 3 | 1 | 0 |
| `observability/observability_foundations.rs` | 6 | 0 | 0 | 6 |
| `observability/plugin_telemetry.rs` | 2 | 0 | 0 | 2 |
| `observability/query_metrics_observability.rs` | 3 | 3 | 0 | 0 |
| `pipes/byte_budgets.rs` | 10 | 8 | 2 | 0 |
| `pipes/journal_budgets.rs` | 18 | 17 | 1 | 0 |
| `pipes/outbox_serialization_throughput_probe.rs` | 2 | 2 | 0 | 0 |
| `pipes/pipe_profiles.rs` | 6 | 6 | 0 | 0 |
| `pipes/qos_late_subscribers.rs` | 2 | 2 | 0 | 0 |
| `pipes/qos_producer_restart.rs` | 3 | 3 | 0 | 0 |
| `pipes/reaction_batching.rs` | 9 | 6 | 3 | 0 |
| `pipes/reaction_delivery_failures.rs` | 5 | 5 | 0 | 0 |
| `pipes/retained_pipes.rs` | 22 | 10 | 12 | 0 |
| `pipes/source_admission_activation.rs` | 5 | 4 | 1 | 0 |
| `pipes/source_admission_feedback_shutdown.rs` | 14 | 14 | 0 | 0 |
| `queries/aggregate_snapshot_e2e.rs` | 5 | 5 | 0 | 0 |
| `queries/builder_entries.rs` | 9 | 2 | 0 | 7 |
| `queries/memory_query_provider_isolation.rs` | 1 | 1 | 0 | 0 |
| `queries/mutation_integrity.rs` | 4 | 4 | 0 | 0 |
| `queries/pipeline_assembly.rs` | 1 | 1 | 0 | 0 |
| `queries/plugin_set.rs` | 5 | 1 | 2 | 2 |
| `queries/producer_provenance.rs` | 1 | 1 | 0 | 0 |
| `queries/queries.rs` | 21 | 20 | 0 | 1 |
| `queries/query_codec.rs` | 5 | 3 | 0 | 2 |
| `queries/query_configuration.rs` | 3 | 3 | 0 | 0 |
| `queries/query_definition_wakeup.rs` | 1 | 1 | 0 | 0 |
| `queries/query_factory_registration.rs` | 2 | 0 | 2 | 0 |
| `queries/query_faults.rs` | 8 | 8 | 0 | 0 |
| `queries/query_input_ports.rs` | 4 | 4 | 0 | 0 |
| `queries/query_output_wipe_e2e.rs` | 6 | 6 | 0 | 0 |
| `queries/query_recovery.rs` | 4 | 3 | 1 | 0 |
| `queries/query_responsiveness.rs` | 2 | 2 | 0 | 0 |
| `queries/query_storage.rs` | 2 | 2 | 0 | 0 |
| `queries/query_test_control.rs` | 14 | 14 | 0 | 0 |
| `reconciliation/addition_control.rs` | 12 | 2 | 1 | 9 |
| `reconciliation/controller.rs` | 19 | 16 | 0 | 3 |
| `reconciliation/deferred_dependencies.rs` | 12 | 6 | 0 | 6 |
| `reconciliation/deployment.rs` | 8 | 0 | 8 | 0 |
| `reconciliation/reconciliation.rs` | 17 | 15 | 0 | 2 |
| `reconciliation/resource_dependencies.rs` | 14 | 0 | 0 | 14 |
| `reconciliation/resource_observation.rs` | 14 | 0 | 0 | 14 |
| `recovery/bootstrap_binding.rs` | 10 | 0 | 10 | 0 |
| `recovery/bootstrap_failure_e2e.rs` | 9 | 3 | 6 | 0 |
| `recovery/graph_bootstrap.rs` | 20 | 17 | 3 | 0 |
| `recovery/input_progress.rs` | 8 | 8 | 0 | 0 |
| `recovery/recovery_contracts.rs` | 19 | 0 | 19 | 0 |
| `recovery/source_progress_record.rs` | 1 | 1 | 0 | 0 |
| `telemetry_scope.rs` | 1 | 0 | 0 | 1 |
| `transactions/middleware.rs` | 35 | 32 | 3 | 0 |
| `transactions/middleware_factory.rs` | 4 | 2 | 2 | 0 |
| `transactions/middleware_recovery.rs` | 21 | 18 | 3 | 0 |
| `transactions/source_transactions.rs` | 7 | 7 | 0 | 0 |
| `transactions/time_merge.rs` | 22 | 22 | 0 | 0 |
| `transactions/time_merge` | 13 | 0 | 13 | 0 |
| `transactions/transaction_model.rs` | 25 | 24 | 0 | 1 |
| `transactions/transaction_model` | 2 | 2 | 0 | 0 |

### 4.6 The tests inside `lib/src`

| Module of `lib/src` | Tests | D | A | P |
|---|---:|---:|---:|---:|
| `application/bootstrap` | 6 | 6 | 0 | 0 |
| `application/reaction` | 8 | 6 | 1 | 1 |
| `application/source` | 7 | 6 | 0 | 1 |
| `builder/entries` | 7 | 0 | 0 | 7 |
| `builder/plugins` | 2 | 0 | 0 | 2 |
| `builder/tests` | 31 | 0 | 21 | 10 |
| `channels/events` | 8 | 8 | 0 | 0 |
| `channels/events_test` | 13 | 8 | 0 | 5 |
| `config/recovery` | 4 | 0 | 4 | 0 |
| `config/schema` | 3 | 0 | 0 | 3 |
| `config/tests` | 30 | 0 | 16 | 14 |
| `definition/compatibility` | 37 | 20 | 2 | 15 |
| `definition/compile` | 74 | 27 | 20 | 27 |
| `definition/error` | 1 | 0 | 0 | 1 |
| `definition/export` | 21 | 5 | 7 | 9 |
| `definition/fingerprint` | 3 | 0 | 3 | 0 |
| `definition/load` | 7 | 0 | 1 | 6 |
| `error` | 15 | 0 | 1 | 14 |
| `graph/bootstrap` | 20 | 10 | 10 | 0 |
| `graph/component` | 25 | 2 | 3 | 20 |
| `graph/continuous_models` | 5 | 3 | 2 | 0 |
| `graph/control` | 33 | 28 | 1 | 4 |
| `graph/delivery` | 33 | 18 | 1 | 14 |
| `graph/engine` | 5 | 0 | 0 | 5 |
| `graph/engine/builder` | 1 | 0 | 0 | 1 |
| `graph/engine/controller/reconcile/tests` | 28 | 7 | 19 | 2 |
| `graph/engine/controller/tests/command` | 9 | 3 | 6 | 0 |
| `graph/engine/controller/tests/execution_regression` | 13 | 0 | 2 | 11 |
| `graph/engine/edge_delivery` | 14 | 12 | 0 | 2 |
| `graph/engine/input_progress` | 5 | 5 | 0 | 0 |
| `graph/engine/port_progress` | 22 | 4 | 14 | 4 |
| `graph/engine/reaction_batching` | 4 | 4 | 0 | 0 |
| `graph/engine/reaction_delivery` | 2 | 0 | 0 | 2 |
| `graph/engine/registry` | 5 | 1 | 0 | 4 |
| `graph/engine/resource_tasks` | 1 | 0 | 1 | 0 |
| `graph/engine/retirement` | 2 | 0 | 2 | 0 |
| `graph/engine/specification` | 10 | 0 | 2 | 8 |
| `graph/engine/tests` | 5 | 0 | 5 | 0 |
| `graph/engine/update_plan` | 4 | 0 | 3 | 1 |
| `graph/incarnations` | 1 | 0 | 1 | 0 |
| `graph/instance` | 7 | 5 | 0 | 2 |
| `graph/output` | 13 | 5 | 5 | 3 |
| `graph/pipe` | 1 | 0 | 1 | 0 |
| `graph/pipe/broadcast` | 1 | 1 | 0 | 0 |
| `graph/pipe/feedback` | 5 | 0 | 1 | 4 |
| `graph/pipe/qos` | 51 | 34 | 17 | 0 |
| `graph/pipe/ranked` | 8 | 8 | 0 | 0 |
| `graph/pipe/retained` | 1 | 1 | 0 | 0 |
| `graph/pipe/retained_store` | 3 | 2 | 0 | 1 |
| `graph/query/api` | 5 | 3 | 2 | 0 |
| `graph/query/configuration` | 4 | 0 | 4 | 0 |
| `graph/query/scheduling` | 3 | 1 | 0 | 2 |
| `graph/query/tests` | 24 | 0 | 24 | 0 |
| `graph/recovery` | 21 | 10 | 11 | 0 |
| `graph/runtime/events` | 4 | 2 | 0 | 2 |
| `graph/runtime/managed` | 1 | 0 | 1 | 0 |
| `graph/runtime/tests` | 138 | 31 | 44 | 63 |
| `lib_core/component_ops` | 5 | 0 | 0 | 5 |
| `lib_core/inspection` | 16 | 0 | 5 | 11 |
| `lib_core/ops` | 23 | 0 | 21 | 2 |
| `lib_core/state_guard` | 7 | 0 | 0 | 7 |
| `lib_core/tests` | 34 | 7 | 15 | 12 |
| `management` | 3 | 0 | 0 | 3 |
| `management/change` | 45 | 13 | 8 | 24 |
| `management/change_source` | 5 | 5 | 0 | 0 |
| `management/journal` | 6 | 0 | 6 | 0 |
| `management/pruning` | 16 | 0 | 2 | 14 |
| `management/references` | 3 | 0 | 0 | 3 |
| `management/runtime` | 8 | 2 | 3 | 3 |
| `management/store` | 1 | 0 | 0 | 1 |
| `management/transitions` | 5 | 0 | 3 | 2 |
| `metrics/query_metrics` | 4 | 0 | 0 | 4 |
| `observability/component_log` | 15 | 2 | 2 | 11 |
| `observability/event_history` | 9 | 1 | 0 | 8 |
| `observability/log_runtime` | 3 | 3 | 0 | 0 |
| `observability/operations` | 5 | 0 | 0 | 5 |
| `observability/plugin_spans` | 3 | 3 | 0 | 0 |
| `observability/plugin_telemetry` | 2 | 0 | 2 | 0 |
| `observability/queues` | 5 | 4 | 0 | 1 |
| `observability/telemetry` | 2 | 0 | 0 | 2 |
| `observability/tests` | 27 | 11 | 4 | 12 |
| `observability/tracing_layer` | 2 | 0 | 1 | 1 |
| `queries/label_extractor` | 5 | 0 | 5 | 0 |
| `queries/tests` | 31 | 14 | 16 | 1 |
| `schema` | 9 | 0 | 0 | 9 |
| `state_stores/config` | 1 | 0 | 0 | 1 |
| `test_fixtures` | 4 | 4 | 0 | 0 |
| `test_fixtures/runtime_behavior` | 3 | 3 | 0 | 0 |

## 5. An order for the cut

### 5.1 Cut first or plug first

**Cut first is less work.**

- The new flow and the old one do not fit side by side. The old one lives in the object of a component (`Instance.inputs`, `outputs`, `sequences`, ...), in the wiring of each edge and in the order of a drain. The new one has one state for the graph. To run both, about 20 files of the controller would need two paths, and one of the two is deleted right after.
- The contract differs in direction: `next` is asked, `run` pushes. Side by side needs an adapter. Choice 5 in `choices.md` says there is none.
- Without the claims, the pipes and the edge drains, Stage 4 gets smaller in the same files: 4.2 (`propagate`, `require_downstream_ready`) and 4.4 (`compatibility.rs`, which loses about 470 of 566 lines).
- Nothing is proven by the old data tests that the new flow must keep. The gate of Stage 5 asks for new rule tests.

**The price.** From step 1 until slice A works, no test in `drasi-lib` moves a record, and no real plugin loads. 453 tests of `lib/tests` go at one time. A defect in the join of plumbing and data shows only when the flow is plugged. The replay of `mcg` in the new crate and the 89 scripted tests cover the two sides, but not the join.

**To keep that stretch short**, start step 1 when the crate has the buffer, a step, the switch and the drain (part of Stage 3.3). Steps 2 to 7 are then deletions beside the slices.

**Who holds the files.** Step 1 and Stage 4.2 to 4.4 change the same files: `start.rs`, `stop.rs`, `drain.rs`, `launch.rs`, `compatibility.rs`, `dependencies.rs`. They cannot be two writers at once. Do step 1 first.

### 5.2 The steps

Line counts are without tests. MIXED counts are estimates.

**Step 0. Free the tests.**

- Stage 1 is done: its 14 files (4,006 lines) are gone.
- Take the Host SDK and the query plugin out of `lib/Cargo.toml`. Split the 74 P tests from the files that import them. Move the 22 query tests of `drasilib_api.rs` aside.
- Dies: the tests that need a real query, about 120 to 150. Some come back in 5.8 of the plan.
- Seam: none. Stub: none.

**Step 1. The still graph. This step cannot be small.**

- One new file in the controller, with the calls of 2.0: `component_changed(state, object, error)`, `reader_added`, `reader_removed`, `ceased(component)`. Its first body: nothing flows and everything has ceased.
- `run_node` becomes: a Service runs, every other role waits until told to stop. `construct_pipe` and `install_pipe` become "Bound". A drain is over at once. The seven fields of `StartContext` get empty values, and an incarnation gets a plain counter.
- Seam: 1 to 5, 7, 8, 9, 11 to 30, 32, 36, 37.
- Lines: about 4,200 in 25 files of `controller/`. `wiring.rs`, `drain.rs` and `compatibility.rs` almost go. `launch.rs` halves.
- Dies: all D tests, about 450 in `lib/tests` and a part of the 358 in `lib/src` that only a run can tell, and the A tests that expect a refusal by a claim, a pipe or a recovery contract.
- Why it is not small: `Instance`, `Active` and `Draining` hold data-path fields that `launch.rs`, `drain.rs`, `completion.rs`, `commit.rs` and `wiring.rs` all use. To remove a field, all users change at once. One writer.
- A way to make it two: first (1a) only change the bodies (the loop, the wiring, the drain) and leave the fields empty. That is small, a few hundred lines, and shows at once if the plumbing stands alone. Then (1b) remove the fields and the dead code. **1a is the experiment to do first.**

**Step 2. The modules of the node loop and the positions.** `engine/edge_delivery`, `emissions`, `flow`, `input_progress`, `port_progress`, `position_binding`, `processing`, `reaction_batching`, `reaction_delivery`, `state_lane`: 6,360 lines. After step 1 only fields in `engine.rs` (204-207) and each other hold them. Keep the metadata half of `publish`. Dies: about 47 unit tests in them. Seam: 14. Small.

**Step 3. The built-in models.** The time merge, 2,319 lines, with 35 tests. If the plan's 5.5 says so, also the middleware and transaction models, 3,825 lines, with about 90 tests. Nothing depends on them but `component/factories.rs`, `definition/compile/slots.rs` and `definition/compile/steps.rs`. Seam: 45, 47. Small. It can also be the first step of all. It must come before step 4, because these models use the recovery and output types.

**Step 4. Recovery, delivery, output bindings, retirement.** `recovery*`, `delivery*`, `incarnations`, `output/bindings`, `engine/recovery`, `engine/retirement`: 5,373 lines, and `management/transitions.rs`, 1,013. Seam: 32 to 35, 41. Dies: about 65 unit tests, and the program `recovery` for the most part. **It needs the answer to question 2 of 2.15.** Half small: `GraphProducerIdentity` and `GraphProducerProgress` are the identity of a record and are used by the application source, the configuration-changes source and the latency code, so the id of a record in the new flow (C9) must exist or those three lose their data side here. `recovery_contract`, `admission`, `recovery_progress` leave the traits in this step.

**Step 5. Bootstrap and state transfer.** `bootstrap*` and `output/state_transfer*`: 5,782 lines. Seam: 9, 19, 31, 43, and `RelationshipPolicy.state_transfer` and `bootstrap_window`. Dies: about 30 unit tests and most of `recovery/graph_bootstrap.rs`, `bootstrap_binding.rs`. Not small in `management/runtime/update_planning.rs`: which readers are rebuilt is woven into the plan of a change (1265-1530).

**Step 6. Pipes, and with them the written form of a connection.** `pipe*`: 10,002 lines without the ranked queue. Seam: 5, 6, 38, 42, 48 to 50. Dies: the program `pipes`, 96 tests, and about 60 unit tests. **The second step that cannot be small**: `DesiredPipe` is in the topology, the compiler, the check of a definition, the export, the settings, the stored record and the inspection. It is the deepest dependency, and that is why it is last. The new written form (`call-sites.md`, 4.5 and 4.6) must be fixed before it. Nothing else waits for this step: until then `DesiredPipe` is data that no one reads.

**Step 7. The contract.** The rest of the data-path methods of section 3 leave the traits, and `StartContext` its fields. The kit takes the place of `scripted.rs`. This is stage 5.1 and 5.2 of the plan and can come right after step 1, beside steps 2 to 6. Slice A of the new flow needs it.

| Step | Lines that go | Small? |
|---|---:|---|
| 0 | 4,006 (Stage 1) | In parts |
| 1 | about 4,200 | No. Try 1a first |
| 2 | 6,360 | Yes |
| 3 | 2,319 to 6,144 | Yes |
| 4 | 5,373 and 1,013 | Partly |
| 5 | 5,782 | Partly |
| 6 | 10,002, and much of `definition` | No |
| 7 | about 450, and the test components | One writer |

### 5.3 Where the new flow plugs in

At five places, after step 1:

1. **The task of a running component** (`controller/launch.rs`, `Operation::Process`): the loop that calls the component and the actions `create`, `take`, `process`, `hold`, `begin`, `openStreams`, `finishLoad`, `restart`, `finishDrain`, `recover`.
2. **A change of a component's state or object**: `command` and the two events of an object (2.0). In `controller/launch.rs` (start, stop, dispose), `controller/completion.rs` and `controller/reconcile/commit.rs`.
3. **The end of a stop**: "ceased" in the place of `advance_drains` (`controller/drain.rs`).
4. **A connection bound or removed**: `controller/reconcile/realize.rs`, `controller/deploy.rs`, `controller/reconcile/commit.rs`.
5. **One clock and one channel back**: `tick` for the graph, and "fail this component" into the controller's event loop (`controller/event_loop.rs`).

The state of the flow belongs to the `Graph` (`engine.rs`), as one value. It does not belong to the object of a component.

## 6. What reading could not confirm

1. That the still graph of step 1a runs. Nothing was built. The code reads as if it does: a bootstrap provider already runs in this way today.
2. How many tests really need data. The counts in section 4 come from a search for words. A run of step 1a gives the true list.
3. The flow lines of MIXED files. They are estimates from ranges of functions, perhaps wrong by a fifth.
4. That each step compiles. The order comes from the type names that each file uses. Macros, trait bounds and calls of methods were not followed.
5. If a program outside this repository uses `freeze_recovery`, `quiesce` or the output catalogue. In this repository the Host SDK uses the catalogue.
6. What the middleware and transaction models are used for by hosts.
7. If the readiness of a component (`requires_readiness_confirmation`) must stay. In `lib/src` only the transaction model implements it (`continuous_models/transaction.rs:1041`). Plugins were not searched.
8. The line numbers and counts are of 2026-12-30, with the changes that are not committed. Other agents were changing `lib/src` tests and `graph-flow/` during the survey, and Stage 1 moves more. The new files in `graph-flow/src` were not read.
