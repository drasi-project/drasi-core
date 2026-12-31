# Survey: the test query of DrasiLib's unit tests

Read at HEAD 839af5104 (branch main-cg), by reading only. Nothing was built or run.
Paths are relative to `drasi-core/lib/src/` unless they start with `lib/`, `components/` or `lib-integration-tests/`.

## 0. The short answer

- 269 test functions in 21 files use the test query. 134 of them never make a query: they only register its factory. Dropping one line is enough.
- 28 need real query evaluation (R). 66 need any model that passes data or has a lifecycle (P). 41 go with the code they test (F).
- **The order in the plan does not compile.** The test query uses types that steps 1.3, 1.4 and 1.5 delete (section 1.3). It must go before them, not at 1.6.
- No non-test function exists only for the test query. Its private support code is already `#[cfg(test)]`. It can go with it, except the few items other tests also use (table 1.4).

## 1. The test query itself

### 1.1 Files

| File | Lines | Holds |
|---|---|---|
| graph/query/fixture.rs | 2,057 | `ContinuousQueryModel` (137), constructors (222-342), `results` 344, `with_recovery_scope` 351, `with_query_configuration` 385, `with_bootstrap` 483, `with_input_bootstrap_resource` 488, `with_source_progress` 498, `impl Component` 1352, `impl ContinuousModel` 1687, `EvaluatorConstructor` 2006, `TEST_QUERY_KIND` 2049, `test_query_factory()` 2052 |
| graph/query/fixture/recovery.rs | 880 | reset, recovery, bootstrap, `BootstrapCounts` |
| graph/query/fixture/delivery.rs | 405 | delivery tracking (`with_delivery_tracking` 78), `QueryDeliveryWakeup`, `QueryTestWakeup` (also behind the feature `test-support`) |
| Total | 3,342 | |

The whole module is `#[cfg(test)]` (graph/query.rs:21-22). It is exported at graph.rs:334-335 (`test_query_factory`, `ContinuousQueryModel`, `TEST_QUERY_KIND`).

### 1.2 Who constructs it

Directly (`ContinuousQueryModel::new...`):
- application/bootstrap/tests.rs:206
- observability/tests/otel_context.rs:424, 641, 698, 867, 987, 1028, 1044
- observability/tests/metrics.rs:636, 695, 738, 747
- graph/engine/controller/tests/execution_regression.rs:107
- graph/query/scheduling/tests.rs:195

Through the factory (`test_query_factory()`):
- builder.rs:475 `with_test_query_factory` (`#[cfg(test)]`), and every test builder that calls it
- test_fixtures/instance.rs:23 `empty_core`, and :44 `query_instance`
- builder/tests.rs:392, 396; definition/compatibility/tests.rs:605; graph/runtime/tests/output_catalogue.rs:1718, 2048, 2144; lib_core/ops/continuous_model_ops/tests.rs:25

### 1.3 What it needs from code that the plan deletes

| Type the test query uses | Deleted by plan step |
|---|---|
| `ResolvedQueryConfig`, `AssignedQueryConfig` | 1.3 |
| `QueryDeclaration`, `QUERY_DECLARATION_FIELD` | 1.3 |
| `QuerySchedulingResource` | 1.4, if nothing else uses it. The Host SDK does (components/host-sdk/src/plugins/processing/binding.rs:189, 202; progress.rs:90, 373), so this type may stay |
| `ContinuousQueryFactory`, `QueryConstructor`, `QueryConstruction` | 1.5 |

So 1.6 has to come first. Also, the unit tests that make a query through an instance do it with the query form (`declare_query`, `build_with_queries`); only about a dozen build the model directly, so moving these tests off the form and off the test query is the same edit.

### 1.4 Code outside the module that serves only it

All of this is `#[cfg(test)]`. It can be deleted with the module, except where the last column names another user.

| Place | Item | Other user |
|---|---|---|
| graph/query/construction.rs:77, 178, 214 | field `QueryConstruction.declaration` and its filling | none |
| graph/query/api.rs:24-37 and its match arms (67, 91, 112, 140, 288, 371, 419, 439, 463) | `LocalQueryOutput`, `QueryApiOutput::Local` | none |
| graph/query/api.rs:376-417, 461 | `local_progress_metrics`, `is_persistent`, `generation` | `generation`: graph/query/api/tests.rs:162-205 and one R test |
| graph/query/bootstrap.rs:17-110 | `BOOTSTRAP_STATE`, `QueryBootstrapState` and its `BootstrapState` impl | none |
| graph/output/bindings.rs:64-70, 208 | `SharedHandoffError`, `index_error`, `validate_query` | none (graph/continuous_models/middleware_recovery.rs:183 has its own `index_error`) |
| graph/recovery/source_progress.rs:712, 718, 724 | `admit`, `confirm`, `confirm_input` | `admit`: graph/recovery/source_progress/tests.rs:426, 440; the other two: none found by name search |
| graph/bootstrap/provider.rs:75 | `mark_completed` | graph/bootstrap/tests.rs:339 |
| state_stores.rs:96-116 | `operation_error`, `check_clear` | none |
| observability/operations.rs:465, 472, 501, 513, 580, 737, 868, 1098-1184 | `query_observer`, `query_observer_for`, `query_input`, `query_results`, `query_state`, `begin_query_phase`, `query_phase`, `QueryOperationObserver`, `run_phase` | observability/operations/tests.rs:249; observability/tests/metrics.rs:439, 473, 580-582; observability/tests/otel_context.rs:523-607. These tests check instrumentation that no product build contains |
| observability/bootstrap.rs:43, 110, 115, 172-188 | `capture`, `guard`, `finish`, `BootstrapTraceGuard` | none found |
| graph.rs:300 | `use drasi_query_common::query_output` | none |
| builder.rs:474-478 | `with_test_query_factory` | the tests |

**Non-test code: nothing exists only for it.** I checked each candidate. The Host SDK's proxy for the real plugin uses the same functions, so they stay: `GraphInputProgress::for_query`, `is_duplicate`, `retain_valid_position` (components/host-sdk/src/plugins/processing/progress.rs:645-695), `relayed_keys` (:956), `check_output_reset` (:313), `new_with_labels` (components/host-sdk/src/plugins/proxy/bootstrap_control.rs:62), `validate_progress` (processing/output.rs:192), `erases_owned_state`, `bind_query_metrics`.
One small exception: `QueryOutputMetrics::record_seq_advance` (metrics/query_metrics.rs:129) is `pub`, and after the deletion only a unit test calls it.

`ContinuousQueryFactory::with_constructor` has a second caller, the Host SDK (components/host-sdk/src/plugins/factory/query.rs:144). Step 1.5 must change that file too.

There is no feature gate and no `pub(crate)` door in product builds that exists for it.

## 2. Files that name it

| File | Tests | Use it | R | P | F | O |
|---|---|---|---|---|---|---|
| application/bootstrap/tests.rs | 6 | 1 | 1 | 0 | 0 | 0 |
| builder/tests.rs | 31 | 15 | 0 | 2 | 4 | 9 |
| definition/compatibility/tests.rs | 37 | 1 | 0 | 1 | 0 | 0 |
| graph/engine/controller/tests/execution_regression.rs | 13 | 2 | 0 | 2 | 0 | 0 |
| graph/query/scheduling/tests.rs | 3 | 1 | 0 | 0 | 1 | 0 |
| graph/runtime/tests.rs | 41 | 40 | 0 | 13 | 7 | 20 |
| graph/runtime/tests/group_lifecycle.rs | 8 | 8 | 0 | 0 | 0 | 8 |
| graph/runtime/tests/lifecycle.rs | 40 | 40 | 4 | 6 | 2 | 28 |
| graph/runtime/tests/output_catalogue.rs | 23 | 23 | 8 | 0 | 1 | 14 |
| graph/runtime/tests/output_catalogue/state_transfer.rs | 3 | 3 | 0 | 0 | 0 | 3 |
| graph/runtime/tests/source_schema.rs | 23 | 23 | 1 | 0 | 0 | 22 |
| lib_core/inspection/tests.rs | 16 | 16 | 0 | 5 | 0 | 11 |
| lib_core/ops/continuous_model_ops/tests.rs | 15 | 15 | 0 | 4 | 9 | 2 |
| lib_core/ops/graph_ops/tests.rs | 8 | 8 | 0 | 6 | 0 | 2 |
| lib_core/tests.rs | 20 | 20 | 0 | 11 | 2 | 7 |
| lib_core/tests/lifecycle_events.rs | 14 | 14 | 0 | 6 | 0 | 8 |
| observability/tests/metrics.rs | 13 | 3 | 0 | 0 | 3 | 0 |
| observability/tests/otel_context.rs | 14 | 6 | 0 | 0 | 6 | 0 |
| queries/tests.rs | 23 | 20 | 5 | 9 | 6 | 0 |
| queries/tests/joins.rs | 7 | 7 | 7 | 0 | 0 | 0 |
| test_fixtures/runtime_behavior.rs | 3 | 3 | 2 | 1 | 0 | 0 |
| Total | | 269 | 28 | 66 | 41 | 134 |

`Use it` counts test functions that register, build or name the test query. The case count is higher: `persistent_query_inputs_replay_...` has 3 cases.
Files with no tests of their own: builder.rs, graph.rs, graph/query.rs, test_fixtures/instance.rs.
graph/query/tests.rs (24 tests of `QueryConfig` hashing) does not use it. It goes with the form.

Helpers built on it:

| File | Helpers |
|---|---|
| builder.rs | `with_test_query_factory` 475 |
| test_fixtures/instance.rs | `empty_core` 23, `query_instance` 44 |
| test_fixtures/runtime_behavior.rs | `pipeline` 47 |
| graph/runtime/tests.rs | `builder` 1026 (also used by lifecycle, output_catalogue, state_transfer, source_schema), `config` 1031, `quiescing_a_query_pauses_its_independently_driven_graph` 3027 |
| graph/runtime/tests/group_lifecycle.rs | `instance` 102 |
| graph/runtime/tests/lifecycle.rs | `stop_interrupts_startup` 208, `source_core` 750, `query_component_ownership` 986, `many_queries_share_one_graph` 1232 |
| graph/runtime/tests/output_catalogue.rs | `started_fixture` 1206, `started_fixture_with` 1210, `running_query` 1557, `persistent_query_incarnation` 2019 |
| graph/engine/controller/tests/execution_regression.rs | `cleanup_preserves_actual_progress_owners` 86 |
| lib_core/inspection/tests.rs | `build_and_start` 27, `build_with_source_and_query` 39 |
| lib_core/ops/continuous_model_ops/tests.rs | `build_core_with_source` 23, `query_form_core` 560 |
| lib_core/tests.rs | `create_test_server` 18, `build_core_with_components` 266 |
| lib_core/tests/lifecycle_events.rs | `create_test_core` 35 |
| observability/tests/otel_context.rs | `observed_transform` 138 |
| queries/tests.rs | `create_test_core` 110 and 923 |
| queries/tests/joins.rs | `create_test_environment` 110 |

## 3. Every test, classified

R: needs real query evaluation. P: any scripted or pass-through model would do. F: goes with what it tests. O: other, that is, it makes no query and only registers the factory or uses the kind text; drop the line.

**Totals: R 28, P 66, F 41, O 134. Sum 269.**

| File and lines | Test | Class | Reason |
|---|---|---|---|
| application/bootstrap/tests.rs:199-242 | `a_query_receives_the_application_snapshot` | R | asserts the bootstrapped rows; also run a second time through the graph |
| builder/tests.rs:82-90 | `test_drasi_lib_builder_empty` | O | no query is made; drop the factory line |
| builder/tests.rs:93-102 | `test_drasi_lib_builder_with_id` | O | no query is made; drop the factory line |
| builder/tests.rs:105-133 | `test_drasi_lib_builder_with_query_no_source` | P | only that a declared model is listed |
| builder/tests.rs:140-153 | `test_builder_creates_initialized_server` | O | no query is made; drop the factory line |
| builder/tests.rs:156-191 | `test_builder_then_add_query` | P | only that a model can be added after the build |
| builder/tests.rs:198-203 | `test_builder_with_id_sets_id` | O | no query is made; drop the factory line |
| builder/tests.rs:206-211 | `test_builder_with_id_accepts_string` | O | no query is made; drop the factory line |
| builder/tests.rs:214-219 | `test_builder_with_priority_queue_capacity` | F | ranked queue capacity |
| builder/tests.rs:222-228 | `test_builder_default_values` | O | no query is made; drop the factory line |
| builder/tests.rs:231-241 | `test_builder_fluent_chaining` | O | no query is made; drop the factory line |
| builder/tests.rs:244-251 | `test_builder_default_id_when_none_set` | O | no query is made; drop the factory line |
| builder/tests.rs:254-324 | `test_builder_query_named_unknown_provider_errors` | F | named store reference of the form |
| builder/tests.rs:327-357 | `test_builder_query_named_provider_creates_query` | F | named store reference of the form |
| builder/tests.rs:360-384 | `test_with_default_state_store_sets_default_backend` | O | declares a query and never looks at it; remove the query |
| builder/tests.rs:387-409 | `refused_query_factory_keeps_its_graph_error` | F | `register_query_factory`, goes with the wrapper factory |
| definition/compatibility/tests.rs:602-688 | `a_declared_query_checks_its_process_local_and_custom_store_claims` | P | checks rule M1.h on a claim, no evaluation; use the stub kind `test.continuous-model/durable-subscriber` of the same file if its claims fit |
| graph/engine/controller/tests/execution_regression.rs:305-307 | `cleanup_preserves_actual_progress_owners_current_thread` | P | needs a model that holds a `QuerySourceProgress` and retires it at stop; the query text is never evaluated |
| graph/engine/controller/tests/execution_regression.rs:310-312 | `cleanup_preserves_actual_progress_owners_multi_thread` | P | needs a model that holds a `QuerySourceProgress` and retires it at stop; the query text is never evaluated |
| graph/query/scheduling/tests.rs:185-377 | `queued_source_updates_and_scheduled_batches_share_the_same_order_in_both_engines` | F | compares the ranked queue plus the test query with drasi-core; the helper source and queue go |
| graph/runtime/tests.rs:188-334 | `graph_registry_is_authoritative_for_owned_components` | P | registry owns the component; drop the form-config asserts |
| graph/runtime/tests.rs:337-437 | `public_operations_share_the_single_graph_runtime` | P | drop the `update_by_name` part |
| graph/runtime/tests.rs:440-477 | `a_cloned_instance_shares_its_graph_backed_query` | F | `GraphQuery` handle |
| graph/runtime/tests.rs:480-549 | `detached_snapshot_status_and_membership_cannot_change_public_inspection` | O | uses only the constant `TEST_QUERY_KIND` as text; put any kind name |
| graph/runtime/tests.rs:552-588 | `detached_snapshot_cannot_veto_a_graph_addition` | O | uses only the constant `TEST_QUERY_KIND` as text; put any kind name |
| graph/runtime/tests.rs:591-666 | `graph_activation_policy_controls_default_startup_and_configuration_reads` | P | start policy only |
| graph/runtime/tests.rs:669-720 | `replacement_preserves_declared_autostart_without_starting_a_stopped_instance` | O | no query is made; drop the factory line |
| graph/runtime/tests.rs:723-822 | `subscriptions_are_declared_with_nodes_and_enforce_graph_removal_policy` | P | edges and removal policy; first half is the form's wait by name |
| graph/runtime/tests.rs:1209-1273 | `invalid_query_addition_retains_the_original_declared_configuration` | F | `QUERY_DECLARATION_FIELD` |
| graph/runtime/tests.rs:1276-1377 | `query_validation_failures_remain_on_declared_nodes` | F | validation of the form |
| graph/runtime/tests.rs:1380-1407 | `query_constructor_validation_happens_after_declaration` | F | the constructor hook |
| graph/runtime/tests.rs:1410-1476 | `missing_dependencies_wait_and_are_created_when_available` | F | wait by name through `declare_query` |
| graph/runtime/tests.rs:1479-1510 | `failed_initialization_requires_a_new_object_and_never_retries_in_a_loop` | O | no query is made; drop the factory line |
| graph/runtime/tests.rs:1513-1578 | `pending_initialization_does_not_block_addition_or_removal` | P | a pending creation; any slow model |
| graph/runtime/tests.rs:1581-1604 | `cancelled_wait_does_not_cancel_controller_owned_creation` | O | no query is made; drop the factory line |
| graph/runtime/tests.rs:1607-1643 | `instance_stop_cancels_pending_auto_start_and_a_new_object_can_restart` | O | no query is made; drop the factory line |
| graph/runtime/tests.rs:1646-1729 | `replacement_cancels_pending_creation_and_fences_existing_waiters` | O | no query is made; drop the factory line |
| graph/runtime/tests.rs:1732-1771 | `duplicate_additions_are_rejected_without_replacing_the_declared_node` | P | duplicate name |
| graph/runtime/tests.rs:1774-1804 | `rejected_query_errors_retain_graph_owned_cleanup` | P | cleanup of a refused addition |
| graph/runtime/tests.rs:1807-1892 | `configured_state_stores_are_borrowed_resources_with_the_original_handles` | O | no query is made; drop the factory line |
| graph/runtime/tests.rs:1895-1983 | `index_aliases_share_one_node_and_query_dependencies_follow_reconfiguration` | P | resource nodes; asserts the form's `backend` dependency, rewrite that part |
| graph/runtime/tests.rs:1986-2159 | `inventory_includes_all_scopes_without_aliasing_names_or_retaining_removed_queries` | P | inventory; uses `PipelineBuilder::index_resource_id`, rewrite that part |
| graph/runtime/tests.rs:2162-2193 | `instance_root_identity_is_rejected_by_admission_with_cleanup_ownership` | O | no query is made; drop the factory line |
| graph/runtime/tests.rs:2196-2234 | `auto_start_is_requested_only_for_a_running_instance_and_failures_stay_on_nodes` | O | no query is made; drop the factory line |
| graph/runtime/tests.rs:2237-2278 | `components_share_instance_lifecycle_without_starting_manual_components` | O | no query is made; drop the factory line |
| graph/runtime/tests.rs:2281-2381 | `startup_starts_an_unconnected_source_and_reports_only_real_failures` | O | no query is made; drop the factory line |
| graph/runtime/tests.rs:2384-2451 | `default_builder_is_and_preserves_public_result_signatures` | F | signatures of the form's functions |
| graph/runtime/tests.rs:2454-2476 | `transient_start_failure_can_be_retried_without_replacing_the_source` | O | no query is made; drop the factory line |
| graph/runtime/tests.rs:2479-2506 | `stop_interrupts_a_pending_component_start` | O | no query is made; drop the factory line |
| graph/runtime/tests.rs:2509-2593 | `concurrent_component_stops_queue_behind_an_in_flight_stop` | O | no query is made; drop the factory line |
| graph/runtime/tests.rs:2596-2685 | `component_starts_queue_and_a_later_stop_supersedes_a_queued_start` | O | no query is made; drop the factory line |
| graph/runtime/tests.rs:2688-2741 | `recreated_subscribers_release_the_retired_source_and_query_dependencies` | P | edges are released |
| graph/runtime/tests.rs:2744-2768 | `committed_creation_failure_remains_addressable_for_awaited_cleanup` | O | no query is made; drop the factory line |
| graph/runtime/tests.rs:2771-2798 | `failed_retirement_retains_the_actual_owner_for_deprovisioning` | O | no query is made; drop the factory line |
| graph/runtime/tests.rs:2801-2854 | `cancelled_replacement_caller_still_selects_the_committed_instance` | O | no query is made; drop the factory line |
| graph/runtime/tests.rs:2857-2909 | `retired_query_handles_cannot_operate_on_the_replacement_and_unbound_queries_stay_live` | F | `queries::Query` handles |
| graph/runtime/tests.rs:2912-2939 | `service_logs_use_the_standard_instance_and_component_keys` | O | no query is made; drop the factory line |
| graph/runtime/tests.rs:2961-3025 | `early_query_activation_failure_is_visible_and_bulk_stop_allows_another_attempt` | P | any model whose start fails |
| graph/runtime/tests.rs:3094-3101 | `query_quiescence_current_thread` | P | pause of a driven graph; needs data to pass |
| graph/runtime/tests.rs:3104-3111 | `query_quiescence_multi_thread` | P | pause of a driven graph; needs data to pass |
| graph/runtime/tests/group_lifecycle.rs:159-176 | `root_group_progress_and_restart_do_not_require_an_api_waiter` | O | no query is made; drop the factory line |
| graph/runtime/tests/group_lifecycle.rs:179-187 | `root_shutdown_before_component_activation_does_not_start_it` | O | no query is made; drop the factory line |
| graph/runtime/tests/group_lifecycle.rs:190-216 | `root_quiescence_preserves_component_instances` | O | no query is made; drop the factory line |
| graph/runtime/tests/group_lifecycle.rs:219-246 | `cancelled_stop_waiter_retains_the_actual_cleanup_owner` | O | no query is made; drop the factory line |
| graph/runtime/tests/group_lifecycle.rs:368-370 | `stop_during_startup_current_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/group_lifecycle.rs:372-374 | `stop_during_startup_multi_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/group_lifecycle.rs:376-378 | `stop_during_failure_cleanup_current_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/group_lifecycle.rs:380-382 | `stop_during_failure_cleanup_multi_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:22-40 | `configuration_checks_use_a_declared_querys_process_local_store_claims` | F | store claims of a `declare_query` |
| graph/runtime/tests/lifecycle.rs:43-66 | `instance_start_does_not_activate_a_failed_manual_query` | P | a manual model whose start fails |
| graph/runtime/tests/lifecycle.rs:87-103 | `compatibility_instance_snapshot_tracks_start_stop_and_restart` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:106-136 | `instance_activation_deadline_is_configurable_and_round_trips` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:148-190 | `startup_total_deadline_preserves_accepted_work_and_configuration` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:193-206 | `non_startup_lifecycle_lock_wait_has_its_own_unaccepted_outcome` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:262-266 | `stop_interrupts_unpolled_or_dropped_startup_current_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:269-273 | `stop_interrupts_unpolled_or_dropped_startup_multi_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:276-297 | `owned_startup_reports_a_panicking_hook_and_remains_stoppable` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:300-329 | `stop_total_deadline_retains_cleanup_and_blocks_restart_until_retry` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:332-365 | `shutdown_outcome_total_deadline_retains_the_driver_for_a_later_join` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:368-401 | `instance_stop_finishes_quiesced_sources` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:404-438 | `component_handle_stop_deadline_retains_its_active_operation` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:441-527 | `partial_start_reports_source_and_query_failures_and_remains_stoppable` | P | a model whose start fails |
| graph/runtime/tests/lifecycle.rs:530-565 | `instance_start_reports_an_already_failed_source_without_retrying_under_its_lock` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:568-614 | `adding_an_auto_start_query_during_instance_start_waits_for_the_lifecycle_boundary` | P | a start during an instance start |
| graph/runtime/tests/lifecycle.rs:617-635 | `quiesced_public_status_is_reconfiguring_not_running` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:640-679 | `a_retry_in_place_is_not_an_error_status` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:682-748 | `quiesced_queries_keep_generation_fenced_snapshot_and_history_reads` | R | snapshot and history of a paused query |
| graph/runtime/tests/lifecycle.rs:759-786 | `empty_instance_accepts_node_first_additions_without_placeholder` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:789-864 | `default_builder_supports_empty_add_remove_readd_without_placeholder` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:867-984 | `clean_restart_preserves_query_generation_and_snapshot` | R | rows and generation after a restart |
| graph/runtime/tests/lifecycle.rs:1219-1223 | `query_component_ownership_and_sibling_progress_on_current_thread` | P | component ownership; reads `graph_query::query_members` (form code), rewrite |
| graph/runtime/tests/lifecycle.rs:1226-1230 | `query_component_ownership_and_sibling_progress_on_multiple_threads` | P | component ownership; reads `graph_query::query_members` (form code), rewrite |
| graph/runtime/tests/lifecycle.rs:1330-1332 | `many_queries_share_one_graph_current_thread` | R | each query's own rows |
| graph/runtime/tests/lifecycle.rs:1335-1337 | `many_queries_share_one_graph_multi_thread` | R | each query's own rows |
| graph/runtime/tests/lifecycle.rs:1340-1472 | `direct_and_factory_additions_preserve_one_root_and_existing_query_components` | P | one root; components stay |
| graph/runtime/tests/lifecycle.rs:1475-1492 | `start_components_starts_auto_start_sources` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:1495-1503 | `start_components_skips_non_auto_start` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:1506-1532 | `stop_all_components_stops_running` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:1535-1586 | `incomplete_instance_stop_is_retried_until_every_component_stops` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:1589-1606 | `stop_all_components_handles_already_stopped` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:1609-1651 | `load_configuration_creates_queries_from_config` | F | `load_configuration` of form queries |
| graph/runtime/tests/lifecycle.rs:1654-1680 | `test_start_component_success` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:1683-1699 | `test_start_component_failure_reverts_to_error` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:1702-1729 | `test_stop_component_success` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:1732-1759 | `test_stop_component_failure_reverts_to_error` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:1762-1769 | `test_get_component_status_found` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:1772-1779 | `test_get_component_status_not_found` | O | no query is made; drop the factory line |
| graph/runtime/tests/lifecycle.rs:1782-1797 | `test_list_components` | O | no query is made; drop the factory line |
| graph/runtime/tests/output_catalogue.rs:641-677 | `source_and_continuous_model_outputs_use_the_same_catalogue_and_subscriber_path` | O | no query is made; drop the factory line |
| graph/runtime/tests/output_catalogue.rs:680-724 | `source_and_continuous_model_snapshots_use_the_same_bounded_live_handover` | O | no query is made; drop the factory line |
| graph/runtime/tests/output_catalogue.rs:727-825 | `snapshot_and_replay_are_independent_and_absence_is_explicit` | O | no query is made; drop the factory line |
| graph/runtime/tests/output_catalogue.rs:828-904 | `providers_report_typed_not_ready_gap_epoch_and_contract_errors` | O | no query is made; drop the factory line |
| graph/runtime/tests/output_catalogue.rs:913-956 | `invalid_registrations_are_rejected_at_addition_and_build` | O | no query is made; drop the factory line |
| graph/runtime/tests/output_catalogue.rs:959-988 | `external_replacement_is_rejected_before_retiring_the_current_output` | O | no query is made; drop the factory line |
| graph/runtime/tests/output_catalogue.rs:1030-1081 | `a_registration_that_changes_after_validation_fails_creation_explicitly` | O | no query is made; drop the factory line |
| graph/runtime/tests/output_catalogue.rs:1084-1143 | `replay_validates_logical_progress_epoch_and_reemission` | O | no query is made; drop the factory line |
| graph/runtime/tests/output_catalogue.rs:1146-1197 | `snapshot_and_replay_must_use_the_ports_declared_schema` | O | no query is made; drop the factory line |
| graph/runtime/tests/output_catalogue.rs:1301-1326 | `graph_state_changes_retire_pending_reads_without_a_registry_update` | O | no query is made; drop the factory line |
| graph/runtime/tests/output_catalogue.rs:1329-1351 | `stop_and_restart_retire_existing_handles_and_pending_reads` | O | no query is made; drop the factory line |
| graph/runtime/tests/output_catalogue.rs:1354-1392 | `absent_capabilities_are_retired_with_their_generation_not_reported_absent` | O | no query is made; drop the factory line |
| graph/runtime/tests/output_catalogue.rs:1395-1427 | `replacement_never_serves_the_replacements_data_through_an_old_handle` | O | no query is made; drop the factory line |
| graph/runtime/tests/output_catalogue.rs:1446-1477 | `removal_and_shutdown_retire_handles_and_release_providers` | O | no query is made; drop the factory line |
| graph/runtime/tests/output_catalogue.rs:1571-1660 | `query_outputs_use_the_common_providers_over_existing_query_state` | R | snapshot, replay and live rows |
| graph/runtime/tests/output_catalogue.rs:1663-1696 | `query_replay_reports_an_explicit_gap_when_retention_is_exceeded` | R | outbox gap of a real query |
| graph/runtime/tests/output_catalogue.rs:1707-1805 | `query_input_middleware_uses_the_upstream_component_for_snapshot_and_live_data` | R | middleware runs before evaluation |
| graph/runtime/tests/output_catalogue.rs:1808-1932 | `configured_query_inputs_bootstrap_from_query_outputs_and_follow_live_changes` | R | query reads query |
| graph/runtime/tests/output_catalogue.rs:1935-2014 | `configured_query_inputs_can_be_declared_before_the_upstream_query` | F | wait by name through `declare_query` |
| graph/runtime/tests/output_catalogue.rs:2087-2101 | `a_persistent_query_keeps_its_incarnation_with_its_state` | R | incarnation is kept with the rows |
| graph/runtime/tests/output_catalogue.rs:2112-2266 | `persistent_query_inputs_replay_missed_changes_and_report_retention_gaps` | R | 3 cases; replay between persistent queries |
| graph/runtime/tests/output_catalogue.rs:2269-2331 | `query_snapshot_follow_retains_changes_and_retires_with_the_generation` | R | snapshot follow of a query's rows |
| graph/runtime/tests/output_catalogue.rs:2334-2373 | `query_snapshot_follow_overflow_is_explicit_and_does_not_stall_queries` | R | snapshot follow of a query's rows |
| graph/runtime/tests/output_catalogue/state_transfer.rs:108-161 | `empty_is_not_absent_and_snapshot_only_never_opens_a_follow` | O | no query is made; drop the factory line |
| graph/runtime/tests/output_catalogue/state_transfer.rs:45-105 | `one_shot_ends_at_40_and_only_follow_receives_41_and_42` | O | no query is made; drop the factory line |
| graph/runtime/tests/output_catalogue/state_transfer.rs:164-232 | `failed_and_cancelled_transfers_release_the_lease_and_never_complete` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:549-551 | `source_schema_discovery_current_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:732-734 | `source_schema_preinitialized_capture_remains_readable_current_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:737-739 | `source_schema_preinitialized_capture_remains_readable_multi_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:849-851 | `source_schema_missing_factory_remains_explicit_current_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:854-856 | `source_schema_missing_factory_remains_explicit_multi_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:859-861 | `source_schema_failed_initialization_retains_cause_current_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:864-866 | `source_schema_failed_initialization_retains_cause_multi_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:1079-1081 | `source_schema_real_deferred_construction_capture_current_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:1084-1086 | `source_schema_real_deferred_construction_capture_multi_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:1089-1091 | `source_schema_discovery_multi_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:1312-1314 | `source_schema_fresh_public_initial_creation_fence_current_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:1317-1319 | `source_schema_fresh_public_initial_creation_fence_multi_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:1322-1324 | `source_schema_stop_current_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:1327-1329 | `source_schema_stop_multi_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:1332-1334 | `source_schema_removal_current_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:1337-1339 | `source_schema_removal_multi_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:1342-1344 | `source_schema_replacement_current_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:1347-1349 | `source_schema_replacement_multi_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:1352-1354 | `source_schema_aggregate_fence_current_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:1357-1359 | `source_schema_aggregate_fence_multi_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:1362-1364 | `source_schema_shutdown_current_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:1367-1369 | `source_schema_shutdown_multi_thread` | O | no query is made; drop the factory line |
| graph/runtime/tests/source_schema.rs:1372-1437 | `graph_schema_merges_source_and_query_context` | R | labels come from the parsed query (`queried_by`) |
| lib_core/inspection/tests.rs:66-75 | `list_sources_empty` | O | no query is made; drop the factory line |
| lib_core/inspection/tests.rs:78-92 | `list_sources_after_adding` | O | no query is made; drop the factory line |
| lib_core/inspection/tests.rs:99-110 | `get_source_status_found` | O | no query is made; drop the factory line |
| lib_core/inspection/tests.rs:113-120 | `get_source_status_not_found` | O | no query is made; drop the factory line |
| lib_core/inspection/tests.rs:127-136 | `list_queries_empty` | O | no query is made; drop the factory line |
| lib_core/inspection/tests.rs:139-149 | `list_queries_after_adding` | P | listing only |
| lib_core/inspection/tests.rs:156-160 | `get_query_status_found` | P | status only |
| lib_core/inspection/tests.rs:163-170 | `get_query_status_not_found` | O | no query is made; drop the factory line |
| lib_core/inspection/tests.rs:177-186 | `list_reactions_empty` | O | no query is made; drop the factory line |
| lib_core/inspection/tests.rs:189-204 | `list_reactions_after_adding` | P | reaction needs a producer |
| lib_core/inspection/tests.rs:211-220 | `get_reaction_status_found` | P | reaction needs a producer |
| lib_core/inspection/tests.rs:223-230 | `get_reaction_status_not_found` | O | no query is made; drop the factory line |
| lib_core/inspection/tests.rs:237-261 | `get_current_config_returns_snapshot` | P | snapshot has one model |
| lib_core/inspection/tests.rs:264-274 | `get_current_config_empty_queries` | O | no query is made; drop the factory line |
| lib_core/inspection/tests.rs:281-297 | `subscribe_source_logs_returns_history_and_receiver` | O | no query is made; drop the factory line |
| lib_core/inspection/tests.rs:300-309 | `subscribe_source_logs_not_found` | O | no query is made; drop the factory line |
| lib_core/ops/continuous_model_ops/tests.rs:38-62 | `add_continuous_model_happy_path` | F | the form's `add_continuous_model_config` route |
| lib_core/ops/continuous_model_ops/tests.rs:65-93 | `add_continuous_model_missing_source_is_retained_as_waiting` | F | the form's `add_continuous_model_config` route |
| lib_core/ops/continuous_model_ops/tests.rs:100-130 | `add_continuous_model_invalid_declaration_keeps_its_cause` | F | the form's `add_continuous_model_config` route |
| lib_core/ops/continuous_model_ops/tests.rs:133-159 | `remove_continuous_model_happy_path` | P | removal only |
| lib_core/ops/continuous_model_ops/tests.rs:162-167 | `remove_continuous_model_nonexistent_returns_error` | O | no query is made; drop the factory line |
| lib_core/ops/continuous_model_ops/tests.rs:174-220 | `list_continuous_models_empty_then_populated` | P | listing only |
| lib_core/ops/continuous_model_ops/tests.rs:227-245 | `get_continuous_model_status_returns_correct_status` | P | status only |
| lib_core/ops/continuous_model_ops/tests.rs:248-258 | `get_continuous_model_status_nonexistent_returns_error` | O | no query is made; drop the factory line |
| lib_core/ops/continuous_model_ops/tests.rs:265-310 | `start_and_stop_query_lifecycle` | P | start and stop only |
| lib_core/ops/continuous_model_ops/tests.rs:317-365 | `get_continuous_model_config_returns_correct_fields` | F | reads back a `QueryConfig` |
| lib_core/ops/continuous_model_ops/tests.rs:390-484 | `every_kind_of_continuous_model_shares_one_collection` | F | lists form queries with other models; read again when the form goes |
| lib_core/ops/continuous_model_ops/tests.rs:487-516 | `a_definition_entry_updates_its_continuous_model_in_place_of_its_id` | F | update by name of the form |
| lib_core/ops/continuous_model_ops/tests.rs:519-537 | `sources_and_reactions_are_not_continuous_models` | F | update/config functions of the form |
| lib_core/ops/continuous_model_ops/tests.rs:574-595 | `owned_admission_resolves_named_inputs_without_a_background_mirror` | F | `declare_query` input by name |
| lib_core/ops/continuous_model_ops/tests.rs:598-658 | `named_query_inputs_wait_then_bind_once_across_rename_and_name_reuse` | F | `declare_query` input by name |
| lib_core/ops/graph_ops/tests.rs:25-56 | `get_graph_empty_has_instance_root` | O | no query is made; drop the factory line |
| lib_core/ops/graph_ops/tests.rs:59-95 | `get_graph_with_components` | P | drop the `query` metadata assert |
| lib_core/ops/graph_ops/tests.rs:102-144 | `get_dependents_source_with_query` | P | drop the kind assert |
| lib_core/ops/graph_ops/tests.rs:147-167 | `get_dependents_leaf_returns_empty` | P | edges only |
| lib_core/ops/graph_ops/tests.rs:174-210 | `get_dependencies_query_depends_on_source` | P | edges only |
| lib_core/ops/graph_ops/tests.rs:213-224 | `get_dependencies_source_has_none` | O | no query is made; drop the factory line |
| lib_core/ops/graph_ops/tests.rs:231-253 | `can_remove_component_safe` | P | edges only |
| lib_core/ops/graph_ops/tests.rs:256-285 | `can_remove_component_unsafe_has_dependents` | P | edges only |
| lib_core/tests.rs:32-39 | `test_build_minimal_instance` | O | no query is made; drop the factory line |
| lib_core/tests.rs:42-63 | `test_is_running_lifecycle` | O | no query is made; drop the factory line |
| lib_core/tests.rs:66-79 | `test_start_then_stop` | O | no query is made; drop the factory line |
| lib_core/tests.rs:82-91 | `test_get_config_returns_runtime_config` | O | no query is made; drop the factory line |
| lib_core/tests.rs:94-123 | `test_component_graph_returns_graph_backed_read_facade` | O | no query is made; drop the factory line |
| lib_core/tests.rs:126-133 | `test_builder_returns_drasi_lib_builder` | O | no query is made; drop the factory line |
| lib_core/tests.rs:327-343 | `snapshot_empty_instance` | O | no query is made; drop the factory line |
| lib_core/tests.rs:346-368 | `snapshot_captures_source_properties` | P | configuration snapshot |
| lib_core/tests.rs:371-402 | `snapshot_captures_query_config` | F | reads back a `QueryConfig` |
| lib_core/tests.rs:405-424 | `snapshot_captures_reaction_properties` | P | configuration snapshot; reaction needs a producer |
| lib_core/tests.rs:427-449 | `snapshot_includes_dependency_edges` | P | edges only |
| lib_core/tests.rs:452-479 | `snapshot_includes_query_to_reaction_edge` | P | edges only |
| lib_core/tests.rs:482-543 | `snapshot_includes_source_to_pipeline_query_edge` | F | the pipeline form |
| lib_core/tests.rs:546-563 | `snapshot_captures_component_status` | P | status only |
| lib_core/tests.rs:566-635 | `snapshot_multiple_sources_and_reactions` | P | configuration snapshot |
| lib_core/tests.rs:638-646 | `snapshot_captures_reaction_auto_start` | P | configuration snapshot; reaction needs a producer |
| lib_core/tests.rs:651-700 | `snapshot_preserves_secret_references_in_source_properties` | P | configuration snapshot |
| lib_core/tests.rs:703-758 | `snapshot_preserves_secret_references_in_reaction_properties` | P | configuration snapshot |
| lib_core/tests.rs:761-805 | `snapshot_preserves_camelcase_keys_from_raw_config` | P | configuration snapshot |
| lib_core/tests.rs:808-874 | `snapshot_mixed_config_values_roundtrip` | P | configuration snapshot |
| lib_core/tests/lifecycle_events.rs:147-234 | `test_source_full_lifecycle_events` | O | no query is made; drop the factory line |
| lib_core/tests/lifecycle_events.rs:241-338 | `test_query_full_lifecycle_events` | P | event order |
| lib_core/tests/lifecycle_events.rs:345-451 | `test_reaction_full_lifecycle_events` | P | event order; reaction needs a producer |
| lib_core/tests/lifecycle_events.rs:458-656 | `test_multi_component_full_lifecycle_events` | P | event order |
| lib_core/tests/lifecycle_events.rs:663-669 | `test_add_duplicate_source_fails` | O | no query is made; drop the factory line |
| lib_core/tests/lifecycle_events.rs:672-703 | `test_add_duplicate_query_fails` | P | duplicate name |
| lib_core/tests/lifecycle_events.rs:706-714 | `test_add_duplicate_reaction_fails` | O | no query is made; drop the factory line |
| lib_core/tests/lifecycle_events.rs:717-737 | `test_start_already_running_source_fails` | O | no query is made; drop the factory line |
| lib_core/tests/lifecycle_events.rs:740-750 | `test_stop_already_stopped_source_fails` | O | no query is made; drop the factory line |
| lib_core/tests/lifecycle_events.rs:753-779 | `test_remove_source_with_dependent_query_fails` | P | dependant exists |
| lib_core/tests/lifecycle_events.rs:782-810 | `test_remove_query_with_dependent_reaction_fails` | P | dependant exists |
| lib_core/tests/lifecycle_events.rs:813-817 | `test_start_nonexistent_source_fails` | O | no query is made; drop the factory line |
| lib_core/tests/lifecycle_events.rs:820-824 | `test_stop_nonexistent_source_fails` | O | no query is made; drop the factory line |
| lib_core/tests/lifecycle_events.rs:827-856 | `test_duplicate_event_subscription_receives_same_events` | O | no query is made; drop the factory line |
| observability/tests/metrics.rs:626-664 | `real_query_distinguishes_inputs_due_work_and_idle_notifications` | F | drives the test query and its `cfg(test)` instrumentation directly |
| observability/tests/metrics.rs:667-717 | `prepared_input_replay_evaluates_only_fresh_inputs` | F | drives the test query and its `cfg(test)` instrumentation directly |
| observability/tests/metrics.rs:720-773 | `durable_output_replay_only_observes_real_bookkeeping_commits` | F | drives the test query and its `cfg(test)` instrumentation directly |
| observability/tests/otel_context.rs:416-505 | `query_phase_detail_is_debug_only_bounded_and_keeps_output_parentage` | F | drives the test query and its `cfg(test)` instrumentation directly |
| observability/tests/otel_context.rs:629-693 | `query_phase_enabled_overhead_characterization` | F | drives the test query and its `cfg(test)` instrumentation directly |
| observability/tests/otel_context.rs:696-747 | `scheduled_work_is_a_new_attempt_even_without_output_and_empty_probes_are_silent` | F | drives the test query and its `cfg(test)` instrumentation directly |
| observability/tests/otel_context.rs:860-932 | `prepared_input_replay_is_not_bootstrap_and_does_not_duplicate_processing` | F | drives the test query and its `cfg(test)` instrumentation directly |
| observability/tests/otel_context.rs:985-1016 | `cancelled_bootstrap_closes_its_root_without_publishing_success` | F | drives the test query and its `cfg(test)` instrumentation directly |
| observability/tests/otel_context.rs:1019-1091 | `output_replay_after_reconstruction_has_new_context_but_no_evaluation` | F | drives the test query and its `cfg(test)` instrumentation directly |
| queries/tests.rs:136-157 | `test_add_query` | P | add only; close to a test in lifecycle_events or continuous_model_ops |
| queries/tests.rs:160-188 | `test_add_duplicate_query` | P | duplicate name; close to a test in lifecycle_events or continuous_model_ops |
| queries/tests.rs:191-218 | `test_delete_query` | P | removal only; close to a test in lifecycle_events or continuous_model_ops |
| queries/tests.rs:221-270 | `test_start_query` | P | status only; close to a test in lifecycle_events or continuous_model_ops |
| queries/tests.rs:273-325 | `test_stop_query` | P | status only; close to a test in lifecycle_events or continuous_model_ops |
| queries/tests.rs:328-368 | `test_missing_subscription_waits_without_leaking_tasks` | F | wait by name through `declare_query` |
| queries/tests.rs:371-393 | `test_add_gql_query` | F | the form's language setting |
| queries/tests.rs:396-446 | `test_start_gql_query` | R | a GQL query must parse and start |
| queries/tests.rs:449-481 | `test_mixed_language_queries` | F | the form's language setting |
| queries/tests.rs:484-512 | `test_get_query_config` | F | reads back a `QueryConfig` |
| queries/tests.rs:515-557 | `test_update_query_rebuilds_it_when_its_query_changes` | F | update of the form |
| queries/tests.rs:560-610 | `test_query_lifecycle` | P | status only; close to a test in lifecycle_events or continuous_model_ops |
| queries/tests.rs:630-648 | `test_query_auto_start_false_not_started_on_add` | P | start policy only |
| queries/tests.rs:652-697 | `test_query_auto_start_false_can_be_manually_started` | P | start policy only |
| queries/tests.rs:701-749 | `test_query_config_preserves_auto_start` | F | reads back a `QueryConfig` |
| queries/tests.rs:761-798 | `test_delete_query_cleans_up_log_history` | P | removal only; close to a test in lifecycle_events or continuous_model_ops |
| queries/tests.rs:988-1048 | `test_current_results_and_history_after_live_events` | R | rows and history |
| queries/tests.rs:1051-1136 | `test_history_gap_error` | R | outbox gap |
| queries/tests.rs:1139-1182 | `test_a_stopped_query_output_is_not_read` | R | output of a stopped query |
| queries/tests.rs:1185-1284 | `test_noop_events_do_not_advance_sequence` | R | no result, no sequence |
| queries/tests/joins.rs:135-238 | `test_basic_join_between_two_sources` | R | synthetic joins (asserts only that a status can be read) |
| queries/tests/joins.rs:241-398 | `test_dynamic_updates_with_joins` | R | synthetic joins (asserts only that a status can be read) |
| queries/tests/joins.rs:401-514 | `test_multiple_joins_in_single_query` | R | synthetic joins (asserts only that a status can be read) |
| queries/tests/joins.rs:517-601 | `test_join_with_non_matching_properties` | R | synthetic joins (asserts only that a status can be read) |
| queries/tests/joins.rs:604-688 | `test_join_with_null_properties` | R | synthetic joins (asserts only that a status can be read) |
| queries/tests/joins.rs:691-786 | `test_join_with_duplicate_keys` | R | synthetic joins (asserts only that a status can be read) |
| queries/tests/joins.rs:789-911 | `test_bootstrap_with_joins` | R | synthetic joins (asserts only that a status can be read) |
| test_fixtures/runtime_behavior.rs:145-316 | `runtime_preserves_ordered_diffs_metadata_snapshots_and_outbox` | R | diffs, metadata, snapshot, outbox |
| test_fixtures/runtime_behavior.rs:319-380 | `scheduled_query_result_preserves_origin_metadata_and_snapshot` | R | `trueFor` result |
| test_fixtures/runtime_behavior.rs:383-479 | `partially_started_instance_can_stop_its_successful_components` | P | a model whose start fails |

Three notes on the F tests:

1. **Telemetry (9).** They measure `cfg(test)` instrumentation, not the plugin's. The real plugin has its own tests in components/host-sdk/tests/query_observability.rs: scheduled work and empty probes (468, 477), replay does not evaluate (536, 545), bootstrap root (809), phases keep parentage (1197, 1209). By name I found no twin for `prepared_input_replay_*` (2 tests) or for `cancelled_bootstrap_closes_its_root_*` (lib/tests/observability/asynchronous_observability.rs:393 covers a failed bootstrap, not a cancelled one). Look at these three before you delete them.
2. **Waiting for an absent producer (rule T2).** lib_core/ops/continuous_model_ops/tests.rs:543-545 says `declare_query` is "the only route" that admits a query naming an absent producer. **That comment is out of date.** The definition and builder routes admit it too: lib/tests/queries/builder_entries.rs:258 `an_input_naming_no_component_waits`, lib/tests/management/larger_graphs.rs:880 (request removes a producer), lib/tests/reconciliation/deferred_dependencies.rs:1006. So the rule keeps its tests. What I did not find is a twin for "binds once across rename and name reuse" (598-658).
3. `every_kind_of_continuous_model_shares_one_collection` and `sources_and_reactions_are_not_continuous_models` mix the form with a rule that may outlive it. Read them again in step 1.3.

## 4. The 28 R tests: can they run in lib/tests with the real plugin?

**Yes, all 28 as far as reading shows.** None needs a crate-private item to make its point. They cannot stay in lib/src with the real plugin: the adapter from the plugin to `ComponentFactory` is in the Host SDK, which depends on drasi-lib, so inside lib's own unit tests it implements the trait of a second copy of the crate.

What lib/tests already has:
- lib/tests/support/query/mod.rs: `query_factory` 32, `plugins` 41, `registry` 55, `builder()` 66, `add_query` 119, `declared` 179, `declare_application_store` 209.
- lib/tests/support/query/plugin_query.rs: `Bindings` (provider, bootstrap, progress, execution), `add` 109, `output` 218, `snapshot` 256, `rows` 261, `replay` 270.
- `drasi_lib::test_support::results` (test_support/results.rs): `add_output` 56, `query_snapshot_by_name` 293, `query_rows_by_name` 307, `query_results_by_name` 358 (gives `output_generation` and `as_of_sequence`), `wait_query_rows_by_name` 396, `query_history` 211.

Moved tests should use `builder()` or `registry()`, not `query_factory()`: step 1.5 deletes `PluginLibrary::query_factory`, which that helper calls.

Crate-private items the R tests reach:

| Item | Reached by | Really needed? | Use instead |
|---|---|---|---|
| `declare_query`, `build_with_queries`, `QueryConfigBuilder` | nearly all | No | `Query::cypher(..).input(..)` with `with_continuous_model` or `add_continuous_model` |
| `component_graph()` (`pub(crate)`, lib_core.rs:1101) and `wait_for_component_status_by_name` | queries, joins, runtime_behavior | No | `core.settled(..)`, `core.component(name)`, `ComponentHandle::wait_started` |
| `CoreFixtures`: `add_application_source`, `query_output`, `add_application_reaction` | queries, output_catalogue, runtime_behavior | No | `ApplicationSource::channel` with `with_components`; `test_support::results::add_output` |
| `DrasiLib::new_with_middleware` (lib_core.rs:315), `initialize`, `register_query_factory` | output_catalogue (3 sites: 1717, 2044, 2143) | Only to give middleware | `drasi_continuous_model_query::plugin_with_middleware_registry` (components/continuous-models/query/src/lib.rs:83); already used in lib/tests/queries/query_configuration.rs |
| `registry_snapshot().query_api()` and `QueryApi::generation()` | lifecycle.rs:906-909 (`clean_restart_...`) | No | `QueryResults::output_generation` |
| `GraphQuery::inspector()` | runtime_behavior.rs:96 | No | `query_snapshot_by_name`, `query_history` |
| `MarkInputFactory`, `fixture_source`, `Shared` in output_catalogue.rs | output_catalogue R tests | No, test code | copy what is needed |

`graph_schema_merges_...` reads `core.graph().schema`, which is public (lib_core/ops/graph_ops.rs:51).

Overlap with tests that exist (compare first; delete instead of moving where equal):
- Joins: lib/tests/queries/query_configuration.rs:381 checks a joined row from two sources. **All 7 join tests here assert only that a status can be read; none asserts a joined row** (joins.rs:237, 397, 510, 600, 687, 785, 910). Moved as they are they are not worth much. Write one or two that assert rows (null key, duplicate key, multiple joins), and drop the rest.
- GQL: lib/tests/queries/queries.rs:1069.
- Scheduled result: lib/tests/queries/queries.rs:985-1029.
- Restart and replay: lib/tests/queries/query_test_control.rs:913; lib-integration-tests/tests/persistent_output.rs:279; lib-integration-tests/tests/management.rs:679 (incarnation).
- Bootstrap from a query: lib/tests/recovery/graph_bootstrap.rs:604.

## 5. The 66 P tests: the smallest replacement inside lib/src

What exists:
- `test_fixtures/creation.rs`: `ComponentFixture` 14, `BuilderFixtures` 75 (`with_graph_source`, `with_component_fixture`), `CoreFixtures` 149 (`add_component_fixture`, `add_application_reaction`, `add_graph_reaction`, `remove_settled`).
- `ControlledSource` (graph/runtime/tests.rs): a source with start and stop control.
- `FixtureModel` (output_catalogue.rs:470-492): a continuous model with `in` and `out`. It forwards nothing (`transform` returns an empty list), and its `out` port has the graph change schema.
- `ConfiguredComponent` (lib_core/tests.rs): a configured component for snapshots.

What is missing: **one shared pass-through continuous model.** The cheapest is one `#[cfg(test)]` file in `test_fixtures`, about 150 lines:
- port `in` with `GraphChangeCodec`'s schema, port `out` with `QueryChangeCodec`'s schema (`add_application_reaction` connects that schema, creation.rs:307);
- `transform` returns nothing, or one encoded row for each input when asked;
- an optional failure at start;
- two helpers beside the present ones: one that adds a model and its input edges by name, one for the builder.

What that covers: about 57 of the 66. The others need something of their own:
- the 2 tests of execution_regression.rs: a local model that holds a `QuerySourceProgress` and retires it at stop;
- the compatibility test: the stub kinds in `definition::fixtures` already exist (`test.continuous-model/durable-subscriber`); it needs one whose `indexes` dependency requires `indexedState`;
- `index_aliases_...`, `inventory_includes_...`, the 2 `query_component_ownership_...`: their asserts name form or pipeline code and need a rewrite;
- the 2 `query_quiescence_...`: they need data to flow.

An alternative for some P tests is to move them to lib/tests with the real plugin. That is the better home for those that only use the public API and duplicate others (9 in queries/tests.rs). lib/tests/support/scripted.rs has a scripted model, but only for lib/tests.

## 6. Proposed order of steps

All of this must be finished before plan steps 1.3, 1.4 and 1.5. The workspace builds and tests pass after each step. One step is about 90 minutes unless said. Line counts are estimates.

| Step | Files | Lines changed | Before | How to show it is done |
|---|---|---|---|---|
| A. Drop the factory from the 134 O tests | graph/runtime/tests.rs (split `builder()` into one with and one without the factory), group_lifecycle, lifecycle, output_catalogue, state_transfer, source_schema, lib_core/*, builder/tests.rs | 100-200 | nothing | same test count, all pass; `with_test_query_factory` is called only by tests of class R, P, F |
| B. Add the pass-through model, use it in lib_core | test_fixtures (new file), inspection, continuous_model_ops, graph_ops, lib_core/tests, lifecycle_events, builder/tests: 34 P tests | 150 new, 400 changed | A | same count; none of these files makes a form query except in F tests |
| C. The 9 P tests of queries/tests.rs | queries/tests.rs, or lib/tests/queries | 300 | B | each test moved, or its twin named in the commit |
| D1. P tests of graph/runtime/tests.rs (13) | that file | 500 | B | same count. Does not surely fit in 90 minutes: three need rewritten asserts. Split 7 and 6 |
| D2. P tests of lifecycle.rs (6), runtime_behavior (1), compatibility (1), execution_regression (2) | those files | 400 | B | same count |
| E1. R tests of output_catalogue (8) | new file in lib/tests/queries or recovery | 700 | nothing; can run beside B-D | moved tests pass with the real plugin; old ones deleted in the same commit. May not fit in 90 minutes: restart, middleware and 3-case replay are separate set-ups. Split 5 and 3 |
| E2. Other R tests: schema 1, lifecycle 4, queries 5, runtime_behavior 2, bootstrap 1, joins 7 (rewrite as 1-2) | new file or existing files in lib/tests/queries | 700 | nothing | as E1 |
| F. Delete the 41 F tests | see section 3 | deletions only | the three checks in section 3 | count falls by exactly the number named |
| G. Delete the test query and section 1.4's code | graph/query/fixture*, graph.rs, graph/query.rs, builder.rs, test_fixtures/instance.rs, and 1.4 | about 3,900 deleted | A-F | the search below prints nothing; no dead-code warning; full test run |

Search for step G: `rg 'test_query_factory|ContinuousQueryModel\b|TEST_QUERY_KIND|query::fixture' lib/src`.
Step F note: many F tests also test the form, so they can go here, before 1.3 deletes the form. The form then has less cover for a short time.
Step G note: the last tests that use `query_phase` and its neighbours (table 1.4) go too, or the functions stay for them. I would delete both: they test nothing that ships.
Text to update at the end: lib/AGENTS.md:118. lib/docs/computation-graph-maintainers-guide.md:1949 and lib/docs/computation-graph-data-design.md:1595 also name it, but they are documents for people; leave them until the owner says so.

A, then B, then C, D1 and D2 in any order. E1 and E2 touch the same lib/src files as D1 and D2 when they delete the old tests, so give one writer to each file.

## 7. What I could not confirm by reading

- That nothing else uses the `cfg(test)` items in table 1.4. I searched by name; only a build with warnings proves it.
- That each R test passes with the real plugin. The plugin and the test query may differ in timing, sequence numbers or metadata. `clean_restart_...`, the incarnation test and the `persistent_query_inputs_...` cases are the most likely to differ.
- That the overlaps in sections 3 and 4 are equal. I matched them mostly by name and purpose, not assert by assert.
- That the P tests keep their meaning with a pass-through model. I classified them from their bodies, but a few depend on query metadata (`get_graph_with_components`, `get_dependents_source_with_query`); I marked those.
- Whether the stub kinds in `definition::fixtures` can declare the M1.h requirement without a change.
- All line and time estimates in section 6.
- The working tree had other people's uncommitted changes (lib/Cargo.toml, lib/spec, lib/tests/management). lib/tests/management/larger_graphs_dependants.rs is not tracked, so I do not rely on it.
