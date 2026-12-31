# What of drasi-lib goes with the old data path

A survey of the frozen copy `.overhaul/trees/base-m4/drasi-core` (`lib/`, read only, 2026-12-30). Nothing was built and no test was run. Paths in the tables are under `lib/src` or `lib/tests`, without `.rs`; a folder name stands for the file of that name and everything below it. Rules are those of `rules/computation-graph.md` and `rules/drasilib-as-a-unit.md`; choices are those of `overhaul/choices.md`.

**How "goes" was found.** (1) Each call out of the new path (`controller/data_flow.rs`, `component_type.rs`, `component_stores.rs`, `application/`, the contract variant of `NodeObject`) was followed. (2) A script followed each name from the public API that `call-sites.md` agrees (sections 3.2 to 3.5) through `lib/src`. It works by name, so "live" can be wrong and "dead" is strong. (3) The places where a file that stays names a file that goes were read. Two results of the script:

| What was cut from the graph of names | Production lines that nothing reaches |
|---|---|
| nothing but the public names outside the agreed API | 11,456 |
| also the role traits, the role methods of `GraphBuilder` and `component/factories.rs` | 15,492 |
| also the modules of 1.1 that only those reach | 37,944 |

The compiler does not say this today: `lib/src/lib.rs` 16-18 allows dead code, unused imports and unused variables for the whole crate.

## Totals

| | Production lines | Share |
|---|---|---|
| stays | 61,443 | 50 % |
| goes, whole files | 43,382 | 35 % |
| goes, out of files that stay | 18,984 | 15 % |
| goes in all | 62,366 | 50 % |
| **all of `lib/src` without tests** | **123,809** | |

## 1. The modules of `lib/src`

Lines are production lines (test modules and test files are in section 2). "Step" is the step of section 4 in which the lines go.

### 1.1 Goes

| File or folder | Lines | Step | What it is, and who calls it |
|---|---|---|---|
| `graph/bootstrap` | 4,724 | 22 | Bootstrap sessions, ports, relay, window, snapshot server, the provider component. Called by `emissions`, `controller/peers`, `graph/query`, `NodeObject::BootstrapProvider`. The contract has `BootstrapProvider` and the runner pulls the stream (B2, B3) |
| `graph/continuous_models/time_merge` | 2,202 | 11 | `source-time-merge`. Called only by `component/factories`. The join replaces it (C5) |
| `graph/continuous_models`, `graph/component/transaction` | 4,107 | 14 | `transactional-middleware`, `transaction` and what a step of them gets. Called only by `component/factories` and `delivery`. See question 1 |
| `graph/delivery` | 882 | 13 | Delivery with its own progress. No caller in the library but `transitions`, `pruning` (`holds_unconfirmed_deliveries`) and `source_progress`; the rest is public for plugins (reactions of `components/reactions`) |
| `graph/recovery`, `graph/incarnations` | 2,258 | 25 | Recovery contracts, producer and source progress. Called by every other old data module; `compile.rs` and `export.rs` for the `recovery` key (key goes: L1, L3) |
| `graph/output` | 2,771 | 25 | Output catalogue, output bindings, the lanes that carry starting state. Called by the old contexts, `peers`, `emissions` and `DrasiLib::output_catalogue` |
| `graph/pipe` | 9,498 | 27 | Bounded, broadcast, ranked, retained and QoS pipes, their stores and admission. Called by the edges, `engine/topology` (`DesiredPipe`) and the compiler. The buffer of an OUT port replaces them (C2). Host SDK and network plugins use the QoS channel |
| `graph/query` | 2,781 | 16, 22 | The query of the older form: factory, pipeline, fingerprint, bootstrap, scheduled source, `QueryApi`. Called by the second query API and `management/runtime/prepare`. Move out first: `QueryStateStoreResource` and `state_store_claims` (`query.rs`), which `component_type`, `builder`, `pruning` and `driver` use |
| `graph/test_clock` | 147 | 22 | A clock for each model in tests. Called by the old contexts and `graph/query`. The kit has `set_graph_time` |
| `graph/control` | 997 | 24 | Messages between neighbours, and readiness. No component of the contract sends or gets one; the only use left is `waitForSubscribers`, which goes (P4) |
| `graph/component/contract` | 476 | 23 | The old role traits and what they return. The five old variants of `NodeObject` are the only callers |
| `graph/component/factories` | 46 | 19 | Registers the four built-in factories in `FactoryRegistry::standard` |
| `graph/component/owned_state` | 43 | 23 | External state of a kind, listed for `pruning`. The contract has no such call. See question 4 |
| `graph/engine/edge_delivery`, `graph/engine/emissions`, `graph/engine/processing`, `graph/engine/reaction_batching`, `graph/engine/state_lane` | 2,665 | 21 | The loops that read, send and acknowledge over edges. Called only by `run_node` and the old part of `launch.rs`. Move out first: `observe@78` of `emissions.rs`, which `launch.rs` uses for every hook |
| `graph/engine/input_progress`, `graph/engine/port_progress`, `graph/engine/position_binding` | 1,931 | 21 | Positions of readers over edges. Called by the loops above and `launch.rs`. The flow core has the positions |
| `graph/engine/recovery`, `graph/engine/retirement` | 788 | 12, 21 | Checks of recovery contracts; the freeze before a retirement. Called by `graph_control`, `event_loop`, `preview`, `transitions` (choice 10) |
| `graph/engine/controller/peers` | 150 | 24 | The task that answers peer messages |
| `graph/engine/controller/compatibility` | 515 | 29 | Matches the claims of the two ends of a connection when it binds. Ports of the contract are checked by the compiler (K2). Its `bind` leaves one line for `realize` |
| `graph/runtime/graph_query`, `graph/runtime/query_assembly` | 1,804 | 16 | Declares a query as a group of nodes. Called by `runtime.rs`, `configuration.rs`, `event_loop.rs` 822, `prepare.rs` 733-942 and `handle.rs` 26, 315, all for `QueryConfig` and `pipeline` |
| `definition/compile/recovery`, `definition/compile/generated` | 438 | 17 | The `recovery` key; the scheduled source beside a query (C10: the query asks with `notify_at`) |
| `definition/compile/steps` | 384 | 14 | The steps of the `transaction` model |
| `definition/fingerprint` | 32 | 28 | The fingerprint of a factory that has none. A type says what it loses (`loss_of`) |
| `management/transitions` | 713 | 12 | Recovery domains and the `retire` directive (choice 10) |
| `management/intents` | 243 | 12 | A second calculation of the plan that only `test_support/reconciliation` compares with. No production caller |
| `config/continuous_model`, `config/input`, `config/recovery` | 385 | 16 | The second written form of a query (`QueryConfig`, `ContinuousModelConfig`) and its recovery policy. `config/schema` is cut with it |
| `queries`, `query_results` | 249 | 16 | The public trait `Query`, the label extractor, the default size of the outbox and two re-exports, for `graph/query` and `QueryConfig` only |
| `channels` | 64 | 16 | Re-exports of the old message types (`SourceEventWrapper`, `QueryResult`). No caller in `lib/src` outside tests |
| `lib_core/ops/continuous_model_ops` | 304 | 15 | A second API for continuous models beside `add_continuous_model(entry)` of `api.rs`. The lifecycle reads in it that `api.rs` calls (73 lines) go into `api.rs` |
| `observability/worker`, `observability/handled_branch`, `observability/query_transaction`, `observability/queues`, `observability/bootstrap`, `observability/detail_metrics`, `observability/plugin_telemetry` | 1,785 | 26 | Metrics and spans of the old loops, pipes, query and bootstrap. No caller on the new path: `data_flow.rs` and `graph-runner` report none. See question 2 |
| **Total** | **43,382** | | 117 files |

### 1.2 Is cut

The file stays. The numbers are the lines that go, exact where the item list is a list of dead items and an estimate (to about a tenth) where a function is cut inside. `@` gives a line of today.

| File | Lines | Go | Step | The items that go |
|---|---|---|---|---|
| `graph` | 494 | 330 | 30 | About 330 lines of re-exports: every name of 3.2 |
| `graph/component/hooks` | 401 | 300 | 23 | The contexts of the old traits (`InitializeContext` to `ApplyContext`, `Assessment`, `UpdateBoundary`). Stay: `LifecycleError`, `FailureKind`, `failure_kind`, `DisposeReason`, `CancellationToken`. `StopMode` is there twice: the one of the contract stays |
| `graph/component/lifecycle` | 1,159 | 120 | 23, 25, 30 | `RelationshipPolicy` with `StateTransfer`, `BootstrapWindowLimits`, `ActivationCoupling`, `DataAvailability`; the failure causes `WindowGap`@321, `DeliveryError`@342, `ControlError`@447 |
| `graph/component/state` | 301 | 60 | 23 | `Backend::Admission`, `is_admission`, the mutations of a step. `ComponentState` stays for the owner record of `pruning` |
| `graph/component_type` | 536 | 420 | 29 | `impl ComponentFactory for ComponentTypeFactory`: the registry holds types, and the compiler asks the type. The settings schema (`inline`, `configuration_schema`) stays |
| `graph/engine` | 712 | 190 | 21, 24, 27 | Fields `feedback`, `providers`, `edge_switches`, `port_views`, `retirement`, `test_controls`, `peers`; `edges` and pipe ends; `validate_input_progress`, `recovery_report_in`, `NodeWorkBudget` use |
| `graph/engine/addition` | 1,234 | 350 | 19 | `from_specification`@295, `require_downstream_ready`, `with_resource`@354, `with_lifecycle_members`@386, `set_control_handler`@494, `connect`@716, `add_component`@777, `component_handle_by_name`@852, `set_subscriptions`@879; the edge part of `insert` |
| `graph/engine/builder` | 941 | 450 | 19 | The role methods (`source`, `continuous_model`, `reaction`, `service`, `bootstrap_provider`, `component`), `connect`, `input_merge`, `feedback_shutdown`, `require_recovery`, `requirements`, `build_components`, `resource_dependency` |
| `graph/engine/configuration` | 142 | 60 | 29 | `GraphConfigurationSnapshot`, a second export beside `export_definition` |
| `graph/engine/control` | 165 | 100 | 25, 26 | The output catalogue, the observations and the peers in the scope of a component |
| `graph/engine/flow` | 429 | 410 | 21 | All but `cancelled`@19, which `deploy`, `event_loop`, `execute`, `realize` and `waits` use |
| `graph/engine/reaction_delivery` | 240 | 170 | 21 | All but the part of `publish` that sends the change of the metadata to the registry. No retry in place, no skip (choice 9) |
| `graph/engine/error` | 283 | 60 | 27 | `PipeDefinitionError` and the pipe, recovery and control causes |
| `graph/engine/execution` | 400 | 20 | 21 | The variant for a processing task of the old loop |
| `graph/engine/node` | 446 | 230 | 20 | The five old variants of `NodeObject` and each arm for them. The variant of the contract is then the only one, so the enum goes too |
| `graph/engine/registry` | 414 | 60 | 29 | `configuration_snapshot`, the schema reader, live answers of old objects |
| `graph/engine/resources` | 510 | 36 | 29 | `observe_resources`@202: an old component told the graph which resources it uses. The contract has no such call |
| `graph/engine/snapshot` | 168 | 50 | 25, 27 | `edges` as pipes, `input_merge`, `recovery_requirements`, `subscriptions`, `readiness_required` |
| `graph/engine/specification` | 2,035 | 1100 | 19, 29 | The trait `ComponentFactory` (30 methods), `ConstructionContext`, the claims (`bound_claims`@1876, `declare_for_build`@1907), the input bindings@1248-1361, `ConstructedComponent::{source,…}`@903-915, port formats. Stay: the settings with references and placeholders, `ResourceHandle`, `ComponentSpecification` |
| `graph/engine/topology` | 1,046 | 300 | 27 | `DesiredPipe`@46-62, 423-545, `envelope_codec`, `select_query_factory`, `kind_capabilities`, `input_merge`, `to_json`; the pipe of an edge |
| `graph/engine/update_plan` | 403 | 200 | 29 | The class of a change from fingerprints and live answers. `plan_by_loss` stays |
| `graph/engine/validation` | 248 | 100 | 21, 27 | `validate_edge_contract`@72, `validate_source_progress`@211, `erase_owned_admission`@218, `validate_admission`@239 |
| `graph/engine/controller/additions` | 472 | 80 | 24 | `readiness_satisfied`@337, `notify_availability`@352, the wait for bound pipes |
| `graph/engine/controller/command` | 388 | 95 | 12, 19, 24, 29 | `FreezeRecovery`, `ProtectComponents`, `RecoveryReport`, `ControlHandler`, `ReadinessPolicy`, `ReadStartingStates`, `RegisterFactory`, `ObserveResources`, `ObservePlugin`, `Subscriptions`, `BindStream`, `SourceSchemaCaptureTestGate`, `ForceCancel`, `Health` |
| `graph/engine/controller/completion` | 716 | 90 | 20, 24 | Peer notices (239, 325-333, 581-590), `activation_failed`@571, the switch of a subscriber of an edge |
| `graph/engine/controller/connections` | 245 | 237 | 24 | All but `stops`@238 (rename the file, or move the function to `stop.rs`) |
| `graph/engine/controller/dependencies` | 452 | 120 | 24 | `required_for_binding` in `binding_dependencies`@19 and `binding_waits`@313: no producer waits for a reader (P4, choice 21); `release_unheld`@390 |
| `graph/engine/controller/deploy` | 258 | 20 | 27 | The binding of pipes |
| `graph/engine/controller/drain` | 317 | 35 | 20 | `release_blocked_sends`@118 with `released_sends` |
| `graph/engine/controller/event_loop` | 1,102 | 270 | 12, 16, 24, 27 | The arms of the commands above (250, 745-805, 822, 1041); `deferred_update`@1067 in its `RequiresRunning` part |
| `graph/engine/controller/graph_control` | 504 | 200 | 12, 19, 24 | The methods of the commands above: `freeze_recovery`, `recovery_report`, `protect_components`, `read_starting_states`, `quiesce_components`, `force_cancel_components`, `register_factory`, `startup_report`, `start_requested`, `stop_components`, `set_lifecycle_policy`, `report_health` |
| `graph/engine/controller/handle_requests` | 423 | 30 | 24 | The wait for `readiness` |
| `graph/engine/controller/instance` | 556 | 230 | 20 | `Instance`: `sequences`, `incarnations`, `inputs`, `reaction_batch`, `input_progress`, `outputs`, `bootstrap`, `rejoins_inputs`. `InstanceSlot`: `description`, `query_api`, `source_schema_reader`, `output_readers`, `recovery`, `uses_*_progress`, `handler`, `observers`, `requires_readiness`, `delivery`, `assessor` |
| `graph/engine/controller/launch` | 1,298 | 510 | 20 | `run_node`@1025-1069 and every branch where `link.is_none()`: 163-201, 226-232, 299-312, 373-393, 492-547, 584-598, 620-636, 660-671, 704-722, 767-934, 961-1009, 1140-1203 |
| `graph/engine/controller/operations` | 336 | 40 | 20 | The peer drivers and control handles |
| `graph/engine/controller/shutdown` | 463 | 50 | 20 | `cleanup_blockers`@19: the clean-up order by replay progress (P14: the order of the connections) |
| `graph/engine/controller/start` | 456 | 40 | 24 | The start that waits for readiness |
| `graph/engine/controller/states` | 285 | 20 | 20 | The arms for a pause that an old object learns from `quiesce` (121-133) |
| `graph/engine/controller/stop` | 464 | 20 | 20 | The release of blocked sends |
| `graph/engine/controller/retire` | 133 | 25 | 25 | The retirement of pipes and output handles |
| `graph/engine/controller/reconcile/commit` | 726 | 110 | 25, 27 | The QoS subscriptions (325-345), edges, output handles |
| `graph/engine/controller/reconcile/execute` | 726 | 50 | 29 | The confirmation of an accepted update of an old object |
| `graph/engine/controller/reconcile/prepare` | 456 | 130 | 20, 21, 29 | The check of an admission (414-440), pipe bindings, the constructors of old objects |
| `graph/engine/controller/reconcile/preview` | 1,581 | 330 | 21, 27, 29 | `recovery_participants`@308, `protected_recovery`, the branches for `!is_of_contract()` (1006, 1127), the edge contract (1500-1530), `validate_update_plan` |
| `graph/engine/controller/reconcile/realize` | 517 | 70 | 27 | The binding of pipes and of claims |
| `graph/engine/controller/reconcile/validate` | 129 | 30 | 30 | The readiness and requirement checks |
| `graph/engine/controller/reconcile/waits` | 439 | 38 | 30 | `drive`, `drive_with_deadline` (no caller) |
| `graph/inspection/entities` | 688 | 170 | 27 | `PipeEntity`, `SubscriptionPipeEntity`, `PipeRepresentation`@588-690 and their links; `GraphEntityKind::Pipe` |
| `graph/inspection/inventory` | 205 | 41 | 30 | `entities`, `plugin_dependents`, `plugin_family_dependents` |
| `graph/inspection/items` | 374 | 40 | 27 | The items of the topology source for pipes |
| `graph/instance/components` | 162 | 60 | 15 | `ComponentBatchBuilder`. `ComponentBatch` stays: `prepare.rs` makes one from each definition |
| `graph/instance/ops` | 350 | 208 | 15 | `create_component(s)`, `add_component(s)`, `graph_control`, `output_catalogue`, `inspect_inventory`, `pipeline`, `inspect_graph`, `graph_info`, `register_query_factory` |
| `graph/runtime` | 1,076 | 330 | 16 | `query_factory`, `add_declared_query`, `update_query`, `start_queries`, `bind_query_input_subscriptions`, `query`, `query_instance`, `register_query_factory`, the query branches of start and stop |
| `graph/runtime/configuration` | 372 | 230 | 16 | `update_owned_query`, `remove_requested`, `remove_owned_with`, the query groups (94, 306, 344) |
| `graph/runtime/inspection` | 483 | 300 | 16, 23 | The schema capture of old objects@39-86, 417-634, `query_configurations_at`, `is_query_node`, `graph_query_configuration_at` |
| `graph/runtime/managed` | 217 | 30 | 19 | The query members of a merge (41) |
| `builder` | 1,656 | 470 | 15, 16 | `QueryConfigBuilder`@1419-1656; `with_query_factory`, `with_component_factories`, `with_components`, `with_component_batch_factory`, `with_provider_registry`, `with_management_resources`, `with_default_state_store`, `with_priority_queue_capacity`, `with_feedback_shutdown`, `with_allow_external_component_ids`, `with_predictable_component_ids`, six `with_*_timeout_ms`, `with_continuous_model_test_control_by_name` |
| `builder/query` | 195 | 12 | 15 | `with_recovery_policy` and the bootstrap timeout of the entry |
| `component_graph/graph` | 188 | 74 | 15 | `get_component_by_id`, `get_component_by_name`, `contains_by_name`, `get_events_by_id`, `get_dependents_by_*`, `get_dependencies_by_*`, `get_neighbors`, `get_entity` |
| `component_graph/node` | 149 | 9 | 15 | `RelationshipKind::reverse` |
| `config/schema` | 768 | 640 | 16 | `QueryConfig`, `AssignedQueryConfig`, `ResolvedQueryConfig`, `DrasiLibConfig` and the checks of them. Stay: names, IDs, `QueryLanguage`, the join types that the builder's `Query` writes |
| `config/runtime` | 108 | 20 | 16 | `From<DrasiLibConfig>`, `feedback_shutdown` |
| `config` | 38 | 20 | 16 | The re-exports of the above |
| `lib` | 372 | 30 | 30 | The re-exports of 3.1, the feature gate of `test-support`, and `#![allow(dead_code, unused_imports, unused_variables)]`@16-18 |
| `lib_core` | 1,084 | 26 | 15 | `provider_registry`@246, `telemetry`@307, `component_logging`@317 |
| `lib_core/component_ops` | 113 | 46 | 15 | `resolve_component_name*`, `component_id_by_name`, `map_component_error` |
| `lib_core/inspection` | 144 | 11 | 15 | The read of `RuntimeConfig` as a `DrasiLibConfig` |
| `definition/compatibility` | 2,368 | 1700 | 28 | The matcher of claims for a connection: `relayed_claims`, `broken_relay`, `connection`, `inputs`, `channels`, `subscribers`, `bootstraps`, `recovery`, `activation`, `input_message` (about 700 lines), and of claims at a slot and in a scope (about 1,000). Stay: which store, secret store or identity provider a component has or waits for (`providers`, `scope_of`, `missing`, `locate_component`), asked of `ComponentType` (`unmet_needs`) |
| `definition/compile` | 2,337 | 220 | 17 | `pipe_capability`, the recovery, the input merge and the time roles in `assemble`@1812; `QUERY_SCHEDULED_KIND`@81 |
| `definition/compile/inputs` | 1,951 | 1120 | 17 | `pipe`@1207, `qos`@1298, `retained`@1805, `journal_pipe`@1147, `policy`@1029, `pipe_fields`, `activations`, `gives_starting_state`, `starts_after_subscribers`, `producer_declaration`, `connection_sites`, about 250 lines of `inputs`@414. `bootstrap_provider` stays without its pipe |
| `definition/compile/settings` | 916 | 400 | 17, 28 | `derived_values`@447, `resolved_views`, `endpoint`, most of `settle`: derived settings are for old factories |
| `definition/compile/slots` | 792 | 460 | 17 | `admission`, `journal`, `wait_for_subscribers`, `output_snapshots`, the roles of `slot_resource` that a type of the contract does not have |
| `definition/settings` | 395 | 65 | 18 | `admission`, `delivery`, `snapshots`, `pipe`, `policy` |
| `definition/export` | 1,849 | 580 | 18 | `pipe`@1091, `qos`@1178, `policy`@1300, `steps`@1664, `bootstrap_capacity`, `default_capacity`, `recovery`, `scope`, `retention`, `gap_policy`, `resource_site` |
| `management` | 931 | 200 | 15 | `remove_component_by_id`, `create_managed_components`, `configuration_is_persistent`, `normalize_definition`, `reconcile_desired_state`, `register_component_factory`, `ComponentRemoval`; `apply_operations` leaves the public type (question 5) |
| `management/apply` | 1,054 | 20 | 18 | The kinds of a removed key |
| `management/authoring` | 46 | 7 | 15 | `adding` |
| `management/change` | 991 | 70 | 18 | The facts of a pipe, a policy, the input merge, the readiness and the recovery |
| `management/findings` | 389 | 25 | 18 | The finding of a claim that does not match (135) |
| `management/isolation` | 540 | 90 | 18 | `applicable_directives`, `share_operations`; the pipe of a bridge |
| `management/journal` | 625 | 12 | 18 | `new_work` |
| `management/pruning` | 1,152 | 130 | 23 | External state (`reaches`@711, `external_kinds`@747), unread admissions, unconfirmed deliveries, the query helpers |
| `management/record` | 703 | 45 | 18 | Recovery and pipe records (81, 481, 487) |
| `management/references` | 895 | 130 | 18 | The references in a pipe, a policy, an admission (391-442, 733-805) |
| `management/request` | 289 | 16 | 15 | `ChangeRequest::provide`, `Validation::is_clean` |
| `management/updates` | 133 | 45 | 12 | `AcceptedDirective` and `DirectiveAction` for `retire` and for a rebuild of old objects |
| `management/store` | 383 | 9 | 28 | `persistent_configuration_claims` |
| `management/runtime` | 369 | 20 | 29 | The query resources (287, 304) |
| `management/runtime/driver` | 1,479 | 110 | 12 | The prepared transition (131, 439, 567), `state_store_claims` |
| `management/runtime/handle` | 688 | 60 | 15 | `wait_updates`, the query members (26, 315) |
| `management/runtime/prepare` | 1,061 | 250 | 16, 29 | `prepare_queries`@885, `prepare_bound_batch`@957, `prepare_existing_batch`@974 |
| `management/runtime/update_planning` | 1,894 | 1000 | 12, 29 | `cascade_rebuilds`@1259 (the flow does B7), `accepted_domain_changes`@1651, `assess_resource_updates`@782, `fingerprint_change`, `retained_interface`, `starting_state`, `validate_live_update`, `rebuild_waits_for_producers`, half of `plan_updates`@926. `loss_of` of the type decides |
| `metrics/query_metrics` | 186 | 55 | 26 | `QueryOperationTimer` and the outbox and transaction values. See question 2 |
| `observability` | 58 | 25 | 26 | The re-exports of the modules that go |
| `observability/component_log` | 442 | 30 | 26 | `ComponentLogBinding` |
| `observability/event_history` | 217 | 23 | 26 | Two readers without a caller |
| `observability/log_runtime` | 570 | 34 | 26 | `init_component_logging`, `max_level`, `default_log_level` (public re-exports without a caller) |
| `observability/operations` | 1,315 | 1150 | 26 | All but the span around a hook (`ObservedOperation` for the six hooks, `OperationFields`): query, reaction, batch, send and commit observations |
| `observability/telemetry` | 499 | 130 | 26 | `queue_edge_info`, `handled_branch_diagnostics`, `operation_filter`, `with_plugin_span_collector`, `with_instance_id`, `with_metric_context`, `with_trace_link_limits`, `with_context_adapter` |
| **Total** | **62,408** | **18,984** | | 99 files |

### 1.3 Stays whole

| Area | Lines | Files |
|---|---|---|
| `application` | 1,133 | the file 195, configuration 152, function 182, input 167, results 335, topology 102 |
| `builder` | 139 | entries 59, plugins 80 |
| `definition` | 4,108 | the file 51, compatibility/host 113, compatibility/locate 190, compile/isolation 512, compile/normal 461, compile/predictable 366, compile/providers 612, compile/values 693, error 174, load 311, registry 226, schema 399 |
| `graph` | 2,550 | component 24, component/lifecycle/model 329, component_stores 404, inspection 187, instance 1072, instance/creation 130, runtime/events 279, runtime/snapshot 125 |
| `graph/engine` | 2,647 | controller 106, controller/data_flow 1020, controller/observations 309, controller/reconcile 107, controller/reconcile/report 59, controller/selection 41, identity 254, resource_tasks 597, run 154 |
| `lib_core` | 2,386 | api 1566, api/state 530, ops 34, ops/graph_ops 59, ops/metrics_ops 74, ops/source_ops 33, state_guard 90 |
| `management` | 2,814 | creation 112, declarations 37, hosted 222, memory 216, runtime/apply 620, runtime/definitions 480, runtime/hosted 404, runtime/isolated 202, seed 156, temporary 203, warnings 162 |
| `observability` | 714 | plugin_spans 368, tracing_layer 346 |
| `state_stores` | 258 | the file 98, config 39, registered 121 |
| single files | 1,270 | component_events 130, component_graph 25, error 581, metrics 29, schema 8, status 485, workers 12 |
| **Total** | **18,019** | |

### 1.4 Test helpers in `lib/src` and `lib/tests`

| Helper | Lines | Answer |
|---|---|---|
| `graph/query/fixture`, `fixture/delivery`, `fixture/recovery` | 3,342 | goes, step 16: a whole second query engine host for tests |
| `test_support/old_form` | 343 | goes, step 9 |
| `test_support/lifecycle_contexts` | 105 | goes, step 23 |
| `test_support/reconciliation`, `checks`, `harness` | 1,473 | is cut, step 12: the comparison with `management/intents` goes |
| `test_support/results`, the clock in `test_support` | 262 + about 300 of 449 | goes, step 16: `OutputCatalogue`, `ContinuousModelTestControl` |
| `test_fixtures/{creation,replayable_source,runtime_behavior,instance}` | 1,353 | goes, steps 8 and 9 |
| `definition/compile/tests` (`Fixture`, an old `ComponentFactory` with about 20 kinds) | 1,038 | is rewritten on types of the contract, step 7 |
| `lib/tests/support/scripted` | 845 | goes, steps 1 and 2; only `wait_status` is used by tests of the new path |
| `lib/tests/support/{feed,graph_fixtures,graph_run,pipe_profiles,persistent_faults,metrics,results}` | | go with their last test, steps 5, 6, 14, 27 |
| `lib/tests/management/definition_compile` | | has no test in it: goes, step 2 |

### 1.5 Places that a deletion must not miss

- `NodeObject`, `StopMode`, `Component`, `Source`, `Reaction`, `ContinuousModel`, `BootstrapProvider` and `Service` exist twice, in `graph/component` and in `drasi_contracts::contract`. After step 23 only the contract's are left.
- Fourteen `STILL GRAPH` marks (in `lib.rs`, `engine.rs`, `flow.rs`, `validation.rs`, `processing.rs`, `edge_delivery.rs`, `port_progress.rs`, `compatibility.rs`, `launch.rs`) stand at code that this survey lets go, apart from the one in `lib.rs`.
- `is_of_contract()` has four askers: `compile/inputs.rs` 411, `compile/settings.rs` 366, `reconcile/preview.rs` 1006, `update_plan.rs` 171. Each loses its other branch.
- Crates that lose a dependency of `lib/Cargo.toml` to check at the end: `drasi-query-ast`, `drasi-query-cypher`, `drasi-query-gql` (label extractor and pipeline), `rmp-serde`, `sha2`, `tokio-stream`, `drasi-middleware` (tests).
- Outside `lib/`, in `components/contracts`, the same subject has its other half: the written keys (`definition.rs`, `definition/entries.rs`), `graph/{admission,exchange,input_position,port_formats,primary_ports,producer_identity,scheduling}.rs`, `component/` (claims, fingerprints), `delivery`, `bootstrap`, `output`, `wire`. This survey did not count it. The build of the unmoved plugins uses it.

## 2. The tests

**S** stays as it is. **G** goes with its module. **R** tests a behaviour that stays, but through components, factories or a kit of the older form. The tests of one file are split by name and by what their bodies use.

| | S | G | R | open | all |
|---|---|---|---|---|---|
| in `lib/src` | 140 | 573 | 319 | | 1,032 |
| in `lib/tests` | 144 | 265 | 267 | 21 | 697 |
| **both** | **284** | **838** | **586** | **21** | **1,729** |

"open" is `tests/handled-branch-ownership`, a crate of its own that uses `drasi-contracts` only (question 3). The counts are of test functions with their attribute (1,729), before `rstest` cases.

**What R means for the work.** 126 of the tests in `lib/tests` get their components from one file, `support/scripted.rs`. They go through the public API only, so the kit under them is exchanged and the test text mostly stays. The others have components of their own. The exchange must come before the deletion for the rules that have no other test. These are the rules that only an R test checks today:

| Rule | R test that checks it | Test on the new path |
|---|---|---|
| P1, one state | `graph/component_graph_conformance`, `lib_core/tests/lifecycle_events` | none: exchange first |
| P9, requests | `component_api_parity`, `controller::a_stop_request_withdraws_a_start_that_waits`, `reconciliation::start_and_stop_requests_are_refused_after_a_failed_creation` | none: exchange first |
| P7, a connection that does not fit | none left (deleted in step 5.0b) | none: write it, with T4 and D2 |
| P11, a node that waits for its change | `reconciliation_order`, `controller/reconcile/tests::created_group_start_waits_…` | none: exchange first |
| T1, what is refused | `drasilib_api::a_cycle_closed_through_a_waiting_name_…`, `a_merge_that_declares_a_store_a_waiting_component_cannot_use_…` | in part: `k6_a_cycle_is_refused`, `u2_…` |
| T4, matched again | `drasilib_api::a_component_on_an_absent_store_is_pending_until_a_merge_declares_it`, `an_input_waits_then_binds_once_…` | none by name: `t2_a_query_waits_for_its_store_…` covers one case |
| D1, W2, W3, W4 | `larger_graphs::i_one_request_with_several_changes_settles_and_its_findings_match`, `drasilib_api::a_clean_definition_has_empty_findings`, `graph_names_a_failed_source_…` | none: exchange first |
| K5, the match with the scope | `isolated_scope` (4), `drasilib_api::a_kind_that_requires_*_of_its_scope_…` | in part: `k4_t2_…`, `t2_a_component_waits_for_the_secret_store` |
| U3, U4, U8 | `drasilib_unit` (16), `apply_definition` | in part: `g6_an_object_that_refuses_its_settings_is_failed` (U4) |

### 2.1 The test programs (`lib/tests`)

| File | S | G | R | Module it goes with; or the rule, and the test on the new path |
|---|---|---|---|---|
| `management/new_data_path` | 28 | 1 |  | S on the new kit. G: `a_connection_with_a_component_of_the_older_form_is_refused_for_now`, step 20 |
| `management/running_changes`, `management/failures_and_ends`, `management/starting_data`, `management/stores`, `management/flow_at_a_component`, `management/real_query`, `management/program_components`, `management/settled`, `management/graph_as_data` | 107 |  |  | On the new kit already. They use at most `wait_status` of the old one |
| `management/drasilib_unit` |  |  | 26 | U1 to U4, U8. Kit. New: `u1_a_second_start_is_on_the_same_object_…`, `u2_a_wrong_setting_…`, `g6_uf4_a_live_setting_…`, `g6_an_object_that_refuses_…`; no other for `u2_the_same_request_id…`, `u2_a_preview_stores_nothing`, `u4_the_next_definition…`, `u8_…` |
| `management/drasilib_api` |  | 2 | 44 | U2, U8, T1, T2, T4, K5, P13. Kit. New in part: `t2_…`, `k4_p13_…`, `p13_a_secret_…`. G: the two about a pipe's store (`an_input_on_an_absent_pipe_store_…`, `removing_the_producer_of_an_input_that_waits_for_its_pipe_store_…`), step 17 |
| `management/larger_graphs` |  |  | 22 | P5, P8, P13, P14, T2, D1, U1, U4 on ten shapes of graph. Kit. New for two components only: `p5_g5_t3_…`, `p8_…`, `p4_…`. Exchange, do not delete |
| `management/apply_definition` |  |  | 16 | U2, U3, U8. Kit. New: `the_schema_of_a_definition_…` only |
| `management/isolated_scope` |  |  | 5 | K5, T2 in an isolation group. Kit. New: none |
| `management/host_components` |  |  | 8 | U2 for parts that a host owns. New: none. Own `Reaction` and factory |
| `management/component_creation_identity`, `management/configuration_batch_identity`, `management/public_component_selectors` |  |  | 17 | U2, IDs and names. New: `u1_a_component_is_built_with_the_id_of_its_instance`. Most go through `graph_control` and `create_components`: rewrite on `apply` and `add_*`, and drop the ones that say the same as `drasilib_api` |
| `management/configuration_snapshot` |  | 1 | 5 | U8. New: `an_export_has_the_settings_of_the_flow_…`. G: `builtin_config_getters_…` (middleware), step 14 |
| `management/instance` |  |  | 7 | P14, U1. New: `p14_…` (5), `the_log_of_a_component_…`. Write again: `builder_rejection_…`, `failed_builder_rollback_…` |
| `management/managed_identity`, `management/managed_identity/journal` |  |  | 3 | P10, U2. New: `p10_a_removal_…`. The journal test: none |
| `management/managed_identity/updates` |  | 2 | 3 | P10, G6. New: `g6_a_new_object_goes_on_with_the_data`. G: `factory_plans_…`, `uncertain_update_completion_…` (plans of a factory), step 29 |
| `management/component_api_parity` |  |  | 1 | P9. New: none |
| `management/reconciliation_order` |  |  | 4 | P11, U3: the order of hooks for each kind of change. New: none |
| `management/reconstruction_definitions` |  |  | 3 | U8. New: `a_function_that_the_program_does_not_give_again_is_in_the_list` |
| `lifecycle/component_object_lifecycle` |  |  | 7 | P2, P3, P14. New: `p2_a_start_calls_…`, `p2_a_failed_initialize_…`, `p3_a_failed_start_…`, `p2_a_stop_hook_that_fails_…`. Write again: `failed_disposal_retains_owner_…`, `initialization_timeout_…`; delete the rest |
| `lifecycle/runtime_lifecycle` |  | 7 | 5 | G: pipes, ports and the graph run alone, step 27. R: P3, P14; new: `p3_a_failed_start_…`, `p14_a_shutdown_without_a_stop_…`: delete |
| `lifecycle/task_execution` |  |  | 2 | P2 on two runtimes. New: `g1_a_thousand_orders_arrive_in_their_order_on_many_threads` in part |
| `reconciliation/controller` |  | 2 | 10 | P2, P3, P8, P9, P10. New: `p3_…`, `p8_…`, `p10_…`. Write again: `a_stop_request_withdraws_…`, `a_failed_dispose_stays_in_disposing_…`. G: the poll budget and the coupling of starts, step 24 |
| `reconciliation/addition_control` |  | 2 | 8 | P9, P10. New: `p10_a_reaction_can_leave_and_another_one_come`. Write again: `pending_construction_does_not_block_additions_…`, `rejected_disposal_cancellation_…`. G: the two of readiness, step 24 |
| `reconciliation/deferred_dependencies` |  |  | 6 | T2, T4, P8. New: `t2_a_query_waits_for_its_store_…`. Write again: `dependency_events_do_not_retry_genuine_failures` |
| `reconciliation/deployment` |  |  | 6 | T2, U2. New: `t2_…`, `p2_a_failed_initialize_…`. Write again: `secret_resolution_is_runtime_only_…` |
| `reconciliation/reconciliation` |  | 1 | 5 | P9, K2. New: `k2_…`. Write again: `start_and_stop_requests_are_refused_…`. G: `acceptance_only_reaction_…`, step 27 |
| `reconciliation/resource_dependencies` |  |  | 14 | P6, T2, T3, P14. New: `k4_p13_…`, `t2_…`. No new test of P6 has two resources that depend on one another: exchange 12, delete 2 |
| `reconciliation/resource_observation` |  | 14 |  | `observe_resources` (`engine/resources`) and the built-in factories, step 29 |
| `graph/graph_entities` |  | 5 | 15 | The graph as data (B4, and the reads of the agreed API). New: `graph_as_data` (4). G: the five about pipes and output progress, step 27 |
| `graph/component_graph_conformance` |  |  | 2 | P1, W1. New: none |
| `graph/component_identity` |  |  | 3 | U2, names. New: none for the fence of old handles |
| `graph/inspection`, `graph/topology` |  |  | 4 | U8. New: none |
| `graph/component_description` |  | 3 |  | Claims of an old instance, step 29. K4 is checked by `k4_…` of the contract and of the new kit |
| `graph/contracts`, `graph/foundations`, `graph/port_formats`, `graph/graph_dataflow` |  | 35 |  | The old traits, claims at ports, pipe profiles and port formats, step 27. C1 and C3 are checked by `c1_…`, `c3_…` of the contract |
| `graph/codec`, `graph/graph_codec` |  | 8 |  | They test the codecs of `drasi-contracts` only, and go with `wire/` there |
| `observability/graph_observability` |  |  | 5 | The metrics of a component's state. New: none |
| `observability/metrics_e2e`, `observability/observability_foundations`, `observability/plugin_telemetry` | 9 |  |  | No old component in them. `direct_graph_identity_…` builds an empty `Graph` |
| `observability/asynchronous_observability`, `observability/execution_context` |  | 4 |  | `observability/worker`; the context of a record over a pipe, step 26 |
| `telemetry_scope` |  |  | 1 | The telemetry of an instance reaches each part. New: none |
| `pipes/*` |  | 63 |  | `graph/pipe`, `graph/engine/reaction_batching`, step 27 |
| `queries/builder_entries` |  |  | 7 | U2 through the builder. Kit. New: `u1_a_definition_of_component_types_…`, `a_kind_that_is_not_registered_…` |
| `queries/plugin_set` |  | 1 | 3 | The plugins of a program. Kit. G: `with_plugins_installs_no_query_factory_…`, step 16 |
| `queries/query_codec`, `queries/query_factory_registration`, `queries/aggregate_snapshot_e2e`, `queries/mutation_integrity` |  | 10 |  | `graph/query`, `component/transaction` and the old query output, step 16. C6 and C7 are checked in the tests of `components/continuous-models/query` |
| `recovery/*` |  | 14 |  | `graph/recovery`, `graph/bootstrap`, step 25 |
| `transactions/middleware`, `transactions/middleware_factory`, `transactions/middleware_recovery`, `transactions/transaction_model` |  | 62 |  | The two built-in models, step 14 (question 1). What the seven transforms do is tested in `middleware/` |
| `transactions/time_merge`, `transactions/time_merge/recovery` |  | 28 |  | The time merge, step 11. C5: `c5_the_join_waits_…` and the tests of `graph-flow` |

### 2.2 The tests in `lib/src`

| Module | S | G | R | Module it goes with; or the rule, and the test on the new path |
|---|---|---|---|---|
| `builder/entries`, `builder/plugins` | 9 |  |  |  |
| `builder/tests` | 9 | 22 |  | S: the 9 about an instance. G: the 22 of `QueryConfigBuilder`, the query factory and the queue size, step 15 |
| `channels/events`, `channels/events_test` | 5 | 16 |  | S: the five of `ComponentEvent` and `ComponentStatus`, moved to `component_events`. G: the old messages, step 16 |
| `config/recovery`, `config/schema`, `config/tests` | 7 | 30 |  | S: the seven about `RuntimeConfig`, names and `SourceSchema`. G: `QueryConfig` and `DrasiLibConfig`, step 16 |
| `definition/compatibility/tests` |  | 29 | 8 | R: K5, T2, D2 (the eight about secrets, identity, a temporary or a volatile store); new: `k4_p13_…`, `k4_t2_…`. G: claims at connections, pipes and recovery, step 28 |
| `definition/compile/predictable/tests`, `definition/compile/tests/identity` |  |  | 8 | U2, IDs. New: none |
| `definition/compile/tests/built_ins`, `definition/compile/tests/generated` |  | 10 |  | The built-in models, step 14 (its time merge examples leave in step 11); the scheduled source, step 17 |
| `definition/compile/tests/connections` |  | 4 | 2 | R: K2, C1; new: `c1_to_port_…`, `k2_…`. G: pipes and the order of starts, step 17 |
| `definition/compile/tests/isolation` |  |  | 7 | Isolation groups. New: none. The bridge's pipe goes out of them |
| `definition/compile/tests/references`, `definition/compile/tests/run_values`, `definition/compile/tests/temporary` |  |  | 15 | U2, references. New: `a_value_of_the_environment_reaches_…`, `a_secret_reaches_…` |
| `definition/compile/tests/refusals` |  | 1 | 5 | T1, U2. New: `u2_a_wrong_setting_…`, `a_kind_that_is_not_registered_…`. G: the atomic publication, step 17 |
| `definition/compile/tests/slots` |  | 6 | 3 | R: K4; new: `k4_…`. G: admission, journals, `waitForSubscribers`, step 17 |
| `definition/compile/tests/waits` |  |  | 6 | T1, T2, T4, K6. New: `k6_…`, `t2_…` in part |
| `definition/compile/values`, `definition/error`, `definition/load/tests` | 9 |  |  |  |
| `definition/export/tests` |  | 1 | 20 | U8. New: `an_export_has_…` in part. G: `rule_12_a_generated_component_never_appears`, step 17. Three examples hold a pipe |
| `definition/fingerprint` |  | 3 |  | Step 28 |
| `error` | 15 |  |  |  |
| `graph/bootstrap/*` |  | 20 |  | Step 22. B2 to B5 are checked in `starting_data` and in `graph-runner` |
| `graph/component/lifecycle/model` | 6 |  |  | P1: the table of states is the model's |
| `graph/component/lifecycle/tests` | 8 | 2 |  | G: ranges of outgoing relationships, uncertain sends, step 27 |
| `graph/component/state`, `graph/component/transaction/tests` | 1 | 8 |  | S: `commits_are_atomic_and_bounded`. G: the mutations and the transaction, steps 14 and 23 |
| `graph/component_type` | 1 |  |  |  |
| `graph/continuous_models/*` |  | 5 |  | Steps 11 and 14 |
| `graph/control/tests` |  | 33 |  | Step 24 |
| `graph/delivery/*` |  | 31 |  | Step 13 |
| `graph/engine`, `graph/engine/builder` | 1 | 5 |  | S: `a_setting_for_an_undeclared_component_…`. G: `NodeWorkBudget`, the merge by event time, step 21 |
| `graph/engine/controller/data_flow`, `graph/engine/resource_tasks` | 2 |  |  |  |
| `graph/engine/controller/reconcile/tests` |  | 2 | 23 | P9, P11, U3 as races inside the controller. New: `t2_a_change_of_a_component_that_waits_ends_at_once` for one. Exchange. G: streams and peer controls, steps 24 and 27 |
| `graph/engine/controller/tests/command`, `graph/engine/controller/tests/execution_regression` |  | 3 | 17 | P9, P14 as races. New: `p14_…` in part. Exchange. G: recovery inspection, the quarantine by a peer, steps 12 and 24 |
| `graph/engine/edge_delivery/tests`, `graph/engine/input_progress`, `graph/engine/port_progress/tests`, `graph/engine/port_progress/tests/catch_up`, `graph/engine/reaction_batching/tests`, `graph/engine/reaction_delivery` |  | 39 |  | Step 21. C2, S3, S5: tests of `graph-flow` and `graph-runner` |
| `graph/engine/registry/tests` |  |  | 5 | P1, P12: what is published, and when. New: `p12_…` in part |
| `graph/engine/retirement` |  | 2 |  | Step 12 |
| `graph/engine/specification/tests` | 4 | 4 |  | S: secrets and their placeholders. G: claims, step 29 |
| `graph/engine/update_plan/tests` |  | 4 |  | Step 29. G6, UF4: `g6_…`, `g6_uf4_…` |
| `graph/incarnations`, `graph/recovery/*` |  | 22 |  | Step 25 |
| `graph/instance` |  |  | 7 | P14, U1. New: `p14_a_second_stop_and_a_second_shutdown_…`. Exchange |
| `graph/output/*` |  | 13 |  | Step 25 |
| `graph/pipe`, `graph/pipe/*` |  | 69 |  | Step 27 |
| `graph/query/*` |  | 36 |  | Steps 16 and 22 |
| `graph/runtime/events`, `graph/runtime/managed` | 1 |  | 4 | P1: a component's events. New: none |
| `graph/runtime/tests` |  | 9 | 29 | P1, P4, P8, P9, U1. New: `p4_…`, `p8_…`, `u1_…`. About half say the same as `drasilib_unit` or `larger_graphs`: delete those, exchange the rest. G: nine about the query of the fixture, step 16 |
| `graph/runtime/tests/group_lifecycle`, `graph/runtime/tests/lifecycle` |  | 4 | 36 | U1, P14, P9 and the time limits. New: `p14_…`, `g4_a_stop_that_reaches_its_limit_…`. No new test of a start limit. G: four with `QueryConfig`, step 16 |
| `graph/runtime/tests/output_catalogue`, `graph/runtime/tests/output_catalogue/state_transfer` |  | 17 |  | Step 25 |
| `graph/runtime/tests/source_schema` |  | 10 | 1 | R: `graph_schema_merges_…` (`component_schema`). G: the capture from an old object, step 23 |
| `lib_core/component_ops`, `lib_core/state_guard` | 12 |  |  |  |
| `lib_core/inspection/tests`, `lib_core/ops/graph_ops/tests`, `lib_core/tests` | 3 | 1 | 40 | The reads of the agreed API. New: `s7_the_status_says_…`. Mostly said again in `drasilib_api::the_reads_…`: keep one of each. G: the pipeline query, step 16 |
| `lib_core/tests/lifecycle_events` |  |  | 14 | P1, P9: the events of each state. New: none |
| `lib_core/ops/continuous_model_ops/tests` |  | 15 |  | The second API, step 15 |
| `management`, `management/references/tests`, `management/runtime/tests/close` | 8 |  |  |  |
| `management/change/tests/properties`, `management/change/tests/records`, `management/change/tests/scenarios` |  | 8 | 36 | U2, U3: what a change is. New: none. G: pipes, policies, journals, delivery, the scheduled source, step 18 |
| `management/journal/tests`, `management/runtime/tests/journal` |  |  | 7 | U2. New: none. Only the helper changes |
| `management/pruning/tests` |  | 3 | 13 | P10. New: `p10_a_removed_query_leaves_nothing_in_its_store`. G: admissions and deliveries (step 13), external state (step 23) |
| `management/runtime/tests/close/shutdown_outcome` |  |  | 2 | P14. New: `p14_…` |
| `management/runtime/tests/recovery` |  | 3 | 1 | R: `detached_dependent_resources_leave_no_dangling_…` (P6). G: recovery assertions, step 12 |
| `management/runtime/update_planning`, `management/store`, `management/transitions` |  | 7 |  | Steps 29, 28 and 12 |
| `metrics/query_metrics` |  | 4 |  | Step 26 (question 2) |
| `observability/component_log/tests`, `observability/log_runtime`, `observability/plugin_spans`, `observability/telemetry`, `observability/tracing_layer` | 25 |  |  |  |
| `observability/event_history/tests` |  |  | 9 | The history of events. New: none. Only `create_test` changes |
| `observability/operations/tests`, `observability/plugin_telemetry`, `observability/queues/tests`, `observability/tests/metrics`, `observability/tests/otel_context` |  | 39 |  | Step 26 (question 2) |
| `queries/*` |  | 33 |  | Step 16. C1, C7: `c1_a_query_joins_its_two_inputs`, `c7_…` and the tests of the query component |
| `schema`, `state_stores/config`, `test_fixtures` | 14 |  |  |  |
| `test_fixtures/runtime_behavior` |  |  | 1 | P14: a partly started instance can be stopped. New: `p14_…`: delete |

## 3. The public API that goes

"Second way" means that the agreed page (`call-sites.md`, section 3) has one way for the same thing, named in the last column.

### 3.1 `DrasiLib`, its builder and the crate root

| Item | Why | The one way |
|---|---|---|
| `DrasiLib::{add_component, add_components, create_component, create_components, create_managed_components, register_component_factory, register_query_factory}` | second way | `add_source`, `add_continuous_model`, `add_reaction`, `apply` |
| `DrasiLib::{add_continuous_model_config, add_continuous_model_with_handle, update_continuous_model_by_name}`, `pipeline` | second way | `add_continuous_model`, `update_component` |
| `DrasiLib::{remove_component_by_id, reconcile_desired_state, normalize_definition, configuration_is_persistent}`, `ComponentRemoval` | second way, or an inner step | `remove_component`, `apply`, `status` |
| `DrasiLib::apply_operations` | not a program's; `components/instance-host` calls it | an interface of the isolation host (question 5) |
| `DrasiLib::{graph_control, output_catalogue, inspect_inventory, inspect_graph, graph_info}` | what is under DrasiLib | `graph`, `components`, `component`, `status` |
| `DrasiLib::{provider_registry, telemetry, component_logging}` | what is under DrasiLib | `logs`, `component_metrics` |
| `DrasiLibBuilder::{with_component_factories, with_components, with_component_batch_factory, with_query_factory, with_provider_registry, with_management_resources}` | old form | `with_component`, `with_plugins`, `with_component_fn`, `with_definition` |
| `DrasiLibBuilder::{with_default_state_store, with_priority_queue_capacity, with_feedback_shutdown, with_activation_timeout_ms` and the five other `with_*_timeout_ms}` | second way | `defaults` and `instance` of the definition |
| `DrasiLibBuilder::{with_allow_external_component_ids, with_predictable_component_ids}` | the page does not have them; tests and the isolation host use them | question 6 |
| `DrasiLibBuilder::with_continuous_model_test_control_by_name`, `test_support::ContinuousModelTestControl`, feature `test-support` | old clock | `set_graph_time` of the kit |
| `QueryConfigBuilder`, `Query::with_recovery_policy`, the bootstrap timeout of `Query` | second way, old query | the entry `Query` |
| crate root: `QueryConfig`, `AssignedQueryConfig`, `ContinuousModelConfig`, `AssignedContinuousModelConfig`, `ContinuousModelEntry`, `ContinuousModelRuntime`, `DrasiLibConfig`, `QueryInputConfig`, `QueryResultConfig`, `RecoveryPolicy`; modules `channels`, `queries`, `query_results` | second written form | `GraphDefinition` |
| `component_graph::ComponentGraph` readers by ID and by name in pairs | second way | `component(name)` |
| `definition::GraphDefinitionExt::{from_yaml, from_path, to_yaml}` | nothing calls them, but the page may: keep until the page is checked | |
| `observability::{init_component_logging, default_log_level, ComponentLogBinding, BootstrapTrace, SnapshotRead, QueryTransactionScope, QueueObservations}`, `TelemetryOptions::{with_plugin_span_collector, with_instance_id, with_metric_context, with_trace_link_limits, with_context_adapter}` | no caller, or the old data path | question 2 |

Of the agreed API, the code does not have yet: `DrasiLib::withdraw`, `DrasiLib::add_plugins`, `DrasiLibBuilder::with_graph`. They are not a part of this work.

### 3.2 `drasi_lib::graph`

| Group | Items (all public today) | Step |
|---|---|---|
| Role traits | `Source`, `ContinuousModel`, `Reaction`, `Service`, `BootstrapProvider`, `Component`, `ComponentManagement`, `LiveAssessor`, `LiveAnswer`, `SnapshotReader`, `SourceSchemaReader`, `ObserverDelivery`, `WakeupSource`, `WorkerFailures`, `ReactionBatching`, `ReactionCompletion`, `InputEnvelope`, `OutputEnvelope`, `EnvelopeMessage`, `ExecutionContext`, `ComponentUpdateDirective`, `ComponentUpdatePlan`, `ComponentUpdateMode`, `ComponentUpdateData` | 23 |
| Contexts | `InitializeContext`, `StartContext`, `PauseContext`, `ResumeContext`, `StopContext`, `DisposeContext`, `ApplyContext`, `Assessment`, `UpdateBoundary`, `OperationScope`, `StateIntent`, `StopMode`, `unsupported` | 23 |
| Bootstrap | the 25 names of `bootstrap*`, `QueryBootstrapResource`, `SubscriberBootstrapProvider`, `BootstrapState` and the rest of `query::bootstrap` | 22 |
| Built-in models | `MiddlewareModel*`, `DurableMiddlewareOptions`, `SourceTimeMerge*`, `LateEventPolicy`, `Transaction*`, `TransactionalContinuousModel*`, `TransactionContext` | 11, 14 |
| Control | `ComponentControl`, `ControlDirection`, `ControlError`, `ControlHandler`, `ControlNotification`, `InvalidPayloadCause`, `PeerMessage` | 24 |
| Delivery | the eleven `Delivery*` names, `TransactionalDeliveryHandler` | 13 |
| Output | `Output*`, `CurrentState*`, `SnapshotBatch*`, `StateTransfer`, `Provision`, and the re-exports of the output readers of the contracts | 25 |
| Recovery | `Recovery*`, `ComponentRecovery`, `Graph{Input,Producer}Progress`, `GraphProducerIdentity`, `QuerySourceProgress*`, `SourceProgress*`, `CommittedProgressPublication` | 25 |
| Pipes | `Pipe`, `PipeProvider`, `PipeControl`, `PipeError`, `BoundedPipe*`, `ByteBoundedPipeConfig`, `Broadcast*`, `RankedInput*`, `Retained*`, `Qos*`, `Admission*`, `SourceAdmission`, `Producer{Session,Status}`, `Replay*`, `SubscriptionStart`, `RetentionPolicy`, `SharedStorageGroup`, `*EnvelopeStore`, `Envelope{Sender,Receiver}`, `Delivery`, `Acknowledgement`, `HandlingOutcome`, `InputMergePolicy`, `PipeMetricsSnapshot` | 27 |
| Query | `ContinuousQuery*`, `QueryApi`, `QueryAuthoring`, `QueryConstruct*`, `QueryFactoryNotRegistered`, `PipelineBuilder`, `QueryScheduled*`, `QuerySchedulingResource`, `QueryResult*`, `QueryRecovery*`, `QueryMiddlewareResource`, `GraphQueryLanguage`, `QueryExecutionSettings`, `QUERY_DECLARATION_FIELD`, `TestClock*` | 16, 22 |
| Factories and claims | `ComponentFactory`, `FactoryDescriptor`, `ConstructedComponent`, `ConstructionContext`, `DeclareContext`, `ComponentConstruction`, `ComponentUpdateContext`, `PortFormat*`, `PortPrimaries`, `InputBinding`; the re-exports `Claim`, `Capability`, `KindCapabilities`, `InstanceClaims`, `InstanceDeclaration`, `BoundClaims`, `Site`, `KindSites`, `Incompatibility`, `Fingerprints`, `FingerprintChange`, `check_edge`, `check_dependency`, `check_bootstrap_edge`; `specification_fingerprints`, `change_class`, `state_rebuild`, `resource_update_plan`, `plan_for_change` | 28, 29 |
| A graph without DrasiLib | `Graph`, `GraphBuilder`, `GraphRun`, `GraphControl`, `ComponentAddition`, `ComponentHandle`, `ComponentBatch`, `ComponentBatchBuilder`, `TopologyBindings`, `GraphConfigurationSnapshot`: stay as inner types, and are public only because tests under `lib/tests` build a graph with them | 30 |
| External state | `OwnedState{Entry,Inventory,Query,Reach}` | 23 |

### 3.3 The written form (types in `components/contracts/src/definition*`)

| Key | Rule or page |
|---|---|
| on an input: `pipe`, `policy`, `initialState` | K2, C2; `ports.<out>.buffer` and `bootstrap` |
| on a component: `publication`, `admission`, `delivery`, `snapshots`, `recovery` | L1, L3; `graph` |
| on a component: `inputMerge`, `waitForSubscribers`, `streams` | C5 (`reorderWindowMs`), P4, one OUT port has one name (`streams` is not on the page: question 7) |
| `bootstrap.provider.pipe` | B3, A10 |
| `defaults.{pipeCapacity, bootstrapPipeCapacity, pipeRequirements, snapshots}`, `instance.feedbackShutdown` | C2, K6 |
| `steps` in a `config` | question 1 |

A contract component refuses `pipe` and `policy` today already. After step 17 the refusal has no exception, and the key can leave the type.

## 4. The order

The whole is 30 steps of about two hours: ten that exchange tests, nineteen that delete, one that ends it. The lines are production lines of `lib/src`. The estimate of two hours is mine, from the number of places to change and not from a trial.

**Three rules for every step.**
1. The tests of a rule are on the new path before the code under their old form goes.
2. A step deletes a module only when all its callers are gone. The table of who calls whom gives the order: loops, then bootstrap, traits, control, recovery and output, pipes.
3. From step 11 on, each step removes the `allow` of `lib.rs` in its copy, builds, and looks at the warnings for its own files. Only step 30 commits the removal.

### 4.1 Tests first

| Step | What | Files | Tests | Needs |
|---|---|---|---|---|
| 1 | The kit under the unit rules is `drasi-scripted-components`. `wait_status` moves to `support/mod` | `management/{drasilib_unit, larger_graphs}`, `support/scripted` | 48 exchanged | |
| 2 | The same for the host API. `support/scripted` goes | `management/{drasilib_api, apply_definition, isolated_scope, definition_compile}`, `queries/{builder_entries, plugin_set}`, `support/{query, definition}` | 75 exchanged; 3 left for steps 16 and 17 | 1 |
| 3 | Hosts with parts of their own, first half | `management/{component_creation_identity, configuration_batch_identity, public_component_selectors, component_api_parity, reconstruction_definitions}`, `telemetry_scope` | 22 | |
| 4 | Second half | `management/{host_components, instance, configuration_snapshot, managed_identity*, reconciliation_order}` | 30; 3 left for steps 14 and 29 | |
| 5 | The life of a component through DrasiLib, not through `Graph::builder` | `lifecycle/*`, `reconciliation/{controller, addition_control, reconciliation}` | 37: about 14 written again, 23 deleted because the new path has them | |
| 6 | Resources and the graph as data | `reconciliation/{deferred_dependencies, deployment, resource_dependencies}`, `graph/{graph_entities, topology, inspection, component_identity, component_graph_conformance}`, `observability/graph_observability` | 55 | |
| 7 | `Fixture` of `definition/compile/tests` becomes types of the contract | `definition/**/tests`, `management/change/tests`, `management/journal/tests` | 116 keep their text; three examples of the export change | |
| 8 | The runtime | `graph/runtime/tests*`, `graph/runtime/events`, `test_fixtures` | 71: about half deleted as said twice | |
| 9 | The facade | `lib_core/**/tests`, `observability/event_history/tests`, `management/{pruning, runtime}/tests`, `graph/instance` | 87 | 8 (both change `test_fixtures`) |
| 10 | Races in the controller, and the missing rules P7, P9, T4, D1 to D3 as new tests | `controller/{reconcile/tests, tests/*}`, `registry/tests`, `management/` (a new file) | 45 exchanged, about 8 new | 1 (the kit) |

### 4.2 Deletions

| Step | What goes | Lines | Tests that go | Needs | Beside |
|---|---|---|---|---|---|
| 11 | The time merge: `continuous_models/time_merge*`, its line in `factories`, its slot in `slots.rs` 598 and `compatibility.rs` | 2,202 | 30 | | 12, 1 to 10 |
| 12 | The `retire` directive and the freeze: `management/{transitions, intents}`, `engine/retirement`; `FreezeRecovery`, `ProtectComponents`; the checks in `test_support/reconciliation` | 1,614 | 11 | | 11, 1 to 8 |
| 13 | `graph/delivery*` | 882 | 32 | 12 | 11 |
| 14 | `transactional-middleware`, `transaction`, `component/transaction`, `compile/steps` | 4,491 | 80 | 11, 13, **question 1** | 15 |
| 15 | The second ways on `DrasiLib`, the builder, `ComponentGraph` (3.1) | 1,333 | 37 | 3, 4, 8, 9 | 14, 17 |
| 16 | `QueryConfig` and everything under it: `runtime/{graph_query, query_assembly}`, most of `graph/query`, `config/*`, `queries`, `channels`. `QueryStateStoreResource` moves to `component_stores` | 6,441 | 137 | 15 | 17, 18 |
| 17 | The compiler refuses the keys of 3.3; `compile/{recovery, generated}`, the pipe half of `inputs`, the journal half of `slots`. A connection gets one fixed inner pipe until step 27 | 2,388 | 17 | 2, 3, 4, 7, 14 | 16 |
| 18 | The same keys in the export, the change, the references, the records | 1,037 | 8 | 17 | 16, 19 |
| 19 | No way to hand in an old object: the role methods of `GraphBuilder`, the constructors of `ConstructedComponent`, `ComponentAddition::with_resource` and the rest, `component/factories` | 1,236 | 0 | 5, 6, 10, 14, 16 | 18 |
| 20 | The five old variants of `NodeObject` and `run_node`; the old fields of `Instance` and `InstanceSlot`. After this step no old code runs. Take `observe` out of `emissions.rs` and `cancelled` out of `flow.rs` first | 1,235 | 1 | 19 | 18 |
| 21 | The loops and the positions: `engine/{edge_delivery, emissions, processing, flow, state_lane, reaction_*, input_progress, port_progress, position_binding, recovery}` | 6,051 | 44 | 20 | 28 |
| 22 | `graph/bootstrap*`, what is left of `graph/query`, `graph/test_clock` | 5,413 | 23 | 21 | 28 |
| 23 | The old traits and contexts; the schema capture; external state in `pruning` | 1,319 | 13 | 22, question 4 | 28 |
| 24 | `graph/control`, `peers`, `connections`, readiness, a producer that waits for a reader | 1,924 | 40 | 23 | 26, 28 |
| 25 | `graph/recovery*`, `graph/output*`, `incarnations` | 5,214 | 66 | 23, 24 | 26, 28 |
| 26 | The observation of the old loops (3.1, last row) | 3,282 | 47 | 22, **question 2** | 24, 25 |
| 27 | The pipes: `graph/pipe*`, `DesiredPipe`, the pipe of an edge in `topology`, `snapshot`, `preview`, `commit`, `event_loop`, the entities | 10,588 | 191 | 17, 18, 25, 26 | 28 |
| 28 | Claims and fingerprints in the compiler: it asks `ComponentType` for ports, needs and settings | 1,991 | 33 | 7, 17 | 21 to 27 |
| 29 | The registry holds types: `ComponentFactory`, `ComponentTypeFactory`, `ConstructionContext`, the assessment and the plans of an update, `controller/compatibility` | 3,236 | 28 | 4, 27, 28 | |
| 30 | The re-exports, the last calls without a caller, `pub(crate)` for the inner types, the unused dependencies; the `allow` of `lib.rs` 16-18 goes and clippy is clean | 489 | | all | |

The numbers of tests add up to the 838 of group G. Where one file is shared by two steps, one or two tests can move between them.

**Largest steps.** 16, 21, 22, 25 and 27 delete whole folders. The work in them is in the files that stay (the "cut" lines of 1.2), not in the lines of the folder. 17, 20, 28 and 29 are few lines with much thought: if one runs over two hours, 17 splits at `inputs` and `slots`, 28 at connections and slots, 29 at `specification` and `update_planning`.

### 4.3 What can run at the same time, in copies of the tree

| Round | Engineers | Files that would meet |
|---|---|---|
| A | {1, 2}, {3, 4}, {5, 6}, {7}, {8, 9}, {11}, {12, 13} | none in production code but `command.rs` and `event_loop.rs` (12 only). 12 changes `test_support/reconciliation`, which 4 uses in `reconciliation_order`: 4 after 12 |
| B | {10}, {14}, then {15, 16}, {17, 18} | 16 and 18: `management/`, other files (`runtime/prepare` against `change`, `record`, `references`) |
| C | {19, 20, 21, 22, 23}, {28} | none: `graph/` against `definition/` |
| D | {24, 25}, {26} | `engine/control.rs`, two regions |
| E | {27}, then {29}, then {30} | |

One writer at a time in `graph/engine/controller/` (steps 12, 19 to 25, 27, 29), as the plan says. The longest chain is 14 steps, about 28 hours: 8, 9, 15, 16, 19 to 25, 27, 29, 30.

## 5. What I could not decide

| # | File | What it does | The question |
|---|---|---|---|
| 1 | `graph/continuous_models/{middleware*, transaction}`, `component/transaction`, `compile/steps` (4,491 lines) | Runs the transforms of `middleware/` in one component, or several steps in one transaction | The page puts transforms at the ports (C3, C4), and the code has none there yet. May the two kinds go before the transforms of a port are built? Steps 19 to 23 wait for the answer, because these models are old objects. I would let them go: nothing in the build uses them |
| 2 | `observability/*` (3,282 lines), `metrics/query_metrics`, `lib_core/ops/metrics_ops` | Metrics and spans of queries, reactions and pipes | The new path records none of them, and `component_metrics` and `progress_metrics` of the agreed API read the old ones. Which metrics does the runner give (S7 asks for a rate for each reader), and are they built before step 26? |
| 3 | `tests/handled-branch-ownership` (21 tests) | Checks who owns a trace handle over a loaded library | Does the plugin boundary of stage 9 still have that handle? The crate tests `drasi-contracts` and not `drasi-lib` |
| 4 | `component/owned_state`, `pruning` 711-757 | Lists data that a kind keeps outside a store (such as a replication slot), so that a start can delete what has no owner | The contract has only `dispose` with erase for this. Does an external state that lost its component have an answer in the new form (P10)? |
| 5 | `management.rs` 722, `management/isolation` | `apply_operations`, which `components/instance-host` calls | What is the interface of the isolation host, and in which crate is it? |
| 6 | `builder.rs` 296, 452 | Whether a definition may bring IDs; IDs that are the same on every run | The page does not have the two methods. `drasilib_api` tests the first. Do they stay? |
| 7 | `definition` key `streams` | A name for the stream of an OUT port | The page neither keeps it nor lets it go |
| 8 | `lib_core/api::component_schema`, `schema` | The merged schema that a source found out | It reads `SourceSchemaReader` of the old traits. Does it read the schema of the OUT ports from now on? Step 23 needs the answer |
| 9 | `definition/compile/isolation`, `components/bridge` | Two isolation groups are joined by a bridge over a pipe | How does a record cross, when there are no pipes? The bridge crate is out of the build, so nothing tests it now. Step 27 needs the answer |
| 10 | `component_graph`, beside `graph::GraphInspection` and the topology source | Three views of the graph as data | `graph()` of the agreed API gives which one? I kept `component_graph` and `inspection` |
| 11 | `config/runtime` | `RuntimeConfig`, which `settings()` gives | Is it a second form of `instance` and `defaults` of the definition? I kept it |

## 6. What was not read

- The bodies of most tests: a test was sorted by its name, the names that its body uses, and the head of its file. The new-path names in section 2 were matched by name, so whoever does steps 5, 6, 8 and 9 compares the two bodies before a deletion.
- The bodies of `completion`, `event_loop`, `reconcile/*`, `update_planning` and `definition/compile` in full: the places that name a module that goes were read, and the rest was not. The estimates of 1.2 are the least sure there and in `definition/compatibility`.
- The unmoved plugins and the crates outside the build. Known users of what goes: `host-sdk`, `instance-host`, `bridge`, `http-delivery-receiver`, the redb configuration store, `lib-integration-tests`, `examples/lib`.
- `components/contracts`, for what goes there.
