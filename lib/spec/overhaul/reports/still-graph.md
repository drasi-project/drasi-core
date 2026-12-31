# The still graph (step 5.0a): results

Paths are under `drasi-core/lib/src/graph/engine/` unless they start with `lib/`. Results of each test: `still-graph-results.tsv` in this folder. The run is `lib-all-tests` of 2026-12-30, 04:13 to 04:41, with a limit of 30 s for each test.

## a. Verdict

1. Yes for the safety net: all 89 scripted tests pass with no record moving. Apart from the race in point 3, I found no failure that shows a wrong state or a wrong order of hooks in the plumbing.
2. The plumbing takes six things from the data path: the entry that says "this connection is bound", the end of a drain, a number for each output, the starting state that a `start` hook asks for, the order of the clean-up at a shutdown, and the end of a finite source. The first three are given; the last three are not, and tests fail for them (P8, P6, P10).
3. One place leans on the timing of the data path: with pipes made at once, a component can start before a connection in its part of the graph is bound (part d, "The race"). It looks like a defect of the plumbing that the old data path hid. It is not repaired: a repair changes when starts happen.

## b. Results

Before the edit: 2,114 passed, 10 skipped (from the brief). Now:

| test program | run | pass | fail | timeout |
|---|---|---|---|---|
| graph | 112 | 75 | 20 | 17 |
| handled_branch_latency | 4 | 0 | 1 | 3 |
| lib (unit) | 1167 | 1061 | 106 | 0 |
| lifecycle | 68 | 30 | 30 | 8 |
| management | 203 | 179 | 9 | 15 |
| observability | 36 | 18 | 12 | 6 |
| pipes | 95 | 62 | 30 | 3 |
| queries | 98 | 25 | 66 | 7 |
| reconciliation | 136 | 70 | 53 | 13 |
| recovery | 67 | 24 | 41 | 2 |
| telemetry_scope | 1 | 1 | 0 | 0 |
| transactions | 127 | 89 | 36 | 2 |
| **total** | 2114 | 1634 | 404 | 76 |

| module of the unit tests | run | pass | fail | timeout |
|---|---|---|---|---|
| application | 21 | 20 | 1 | 0 |
| builder | 40 | 40 | 0 | 0 |
| channels | 21 | 21 | 0 | 0 |
| config | 37 | 37 | 0 | 0 |
| definition | 143 | 143 | 0 | 0 |
| error | 15 | 15 | 0 | 0 |
| graph | 579 | 479 | 100 | 0 |
| lib_core | 85 | 85 | 0 | 0 |
| management | 110 | 110 | 0 | 0 |
| metrics | 4 | 4 | 0 | 0 |
| observability | 59 | 59 | 0 | 0 |
| queries | 36 | 33 | 3 | 0 |
| schema | 9 | 9 | 0 | 0 |
| state_stores | 1 | 1 | 0 | 0 |
| test_fixtures | 7 | 5 | 2 | 0 |
| **total** | 1167 | 1061 | 106 | 0 |

## c. The safety net: 89 scripted tests, 89 pass

| file | tests | pass | fail | timeout |
|---|---|---|---|---|
| `drasilib_unit.rs` | 26 | 26 | 0 | 0 |
| `larger_graphs.rs` | 22 | 22 | 0 | 0 |
| `isolated_scope.rs` | 5 | 5 | 0 | 0 |
| `drasilib_api.rs` (scripted) | 36 | 36 | 0 | 0 |

They passed in both runs of `--test management` and in the full run. The 36 of `drasilib_api.rs` are my reading of the brief: the tests of that file whose body uses neither the query plugin (`plugins()`) nor the provider plugins (`provider_…`). The count agrees with the brief. The 22 others of that file: 12 pass, 10 time out, all 10 with a real query that waits for rows.

One signal was corrected after the first management run: `StartContext::with_unconnected_inputs` said "true" for every component, and queries then refused to start. It is a fact of the definition, not of the flow, so its old expression is back. That turned 6 failing tests into passing ones.

## d. The other failing tests

299 of the 480 are **needs data**: the test sends a record (or lets a source or a query make one) and waits for it. By program: queries 73, lib (unit) 63, transactions 36, pipes 31, graph 25, recovery 25, management 23, observability 15, handled_branch_latency 4, lifecycle 4.

The other 181, by cause:

| cause | tests | why it fails | place in the code | example |
|---|---|---|---|---|
| P1 | 18 | A connection that must be refused at bind is Bound (the claims of the ends, the starting state, the pairing, the catch-up are not compared). | `check_edge_compatibility`, `controller/compatibility.rs`. Asked for by the brief. | `component_description::binding_an_incompatible_edge_later_fails_without_rejecting_the_change` |
| P2 | 7 | The test gives a pipe provider that fails. No pipe is made, so the provider is never called and the connection is Bound; the test expects a failed binding, and in two tests that the subscriber stays Blocked. | `construct_pipe`, `controller/wiring.rs`. How the plumbing handles a failed bind has no other cause left in these tests. | `runtime_lifecycle::partial_provider_setup_retains_good_bindings_until_scoped_cleanup` |
| P3 | 13 | A refusal for a recovery contract, an input progress, a port view or a stored incarnation is gone. | `validate_recovery`, `validate_recovery_activation` (`engine.rs`), `validate_source_progress` (`validation.rs`), `prepare` and `validate_output_bindings` (`reconcile/prepare.rs`), `verify_recovery` (`reconcile/execute.rs`), `assign_output_incarnations` (`flow.rs`), the start checks in `launch.rs`. | `graph_dataflow::a_durable_output_with_nowhere_to_keep_its_incarnation_is_refused` |
| P4 | 1 | The test holds the producer's object and expects the failure at the boundary (phase Removal). The drain of the boundary was the code that took that object, so the failure now comes one step later (phase Binding). | `execute_reserved`, `reconcile/execute.rs`. | `graph::engine::controller::reconcile::tests::failed_reconciliation_retains_boundary_and_resume_failures` |
| P5 | 1 | The test counts the pipe ends in the slot of a component (`inputs.len() == 1`); there are none. (Everything before that line passed.) | `install_pipe`, `controller/wiring.rs`. | `graph::engine::controller::reconcile::tests::failed_commit_preflight_preserves_slots_bindings_counters_and_publications` |
| P6 | 2 | At a shutdown a subscriber must wait for the clean-up of the producer whose view keeps its position. The view has no members, so nothing holds the subscriber. | `cleanup` (its map of blocked owners), `controller/shutdown.rs`, fed by `refresh_port_views`, `port_progress.rs`. | `graph::engine::controller::tests::execution_regression::cleanup_preserves_actual_progress_owners_current_thread` |
| P7 | 3 | The metric that names the two ends of a queue is registered when the pipe is made. | `construct_pipe`, `controller/wiring.rs`. | `graph_observability::queue_edge_info_names_both_ends_of_each_bound_edge` |
| P8 | 34 | A `start` hook reads its starting state from the graph, and there is no such input: "has no bound bootstrap input". The subscriber is Failed, and the source, which waits for its readers to be ready, stays Starting. | `BootstrapPorts` in `StartContext`, filled by `install_pipe`. The largest place where a hook of the plumbing itself needs the data path. | `graph::engine::port_progress::tests::catch_up::a_crash_during_catch_up_recovers_cleanly::current_thread` |
| P9 | 13 | The test needs a component that fails while it runs, and only a data hook (`next`, `handle`) makes that failure. | `run_node`, `processing.rs`. | `graph::runtime::tests::group_lifecycle::stop_during_failure_cleanup_current_thread` |
| P10 | 10 | The test waits for the run to end by itself, and only the end of a source (`next` gives none) does that. | `run_node`, then the completion of Process. Not given: an end at once would publish other states. | `runtime_lifecycle::clean_restart_creates_fresh_provider_instances_and_old_controls_are_inert` |
| P11 | 25 | The test needs a record in a handler, or a full pipe, so that a stop, a pause or a cancel has something to wait for. | `run_node`, `begin_drain`, `advance_drains`. | `graph::runtime::tests::query_quiescence_current_thread` |
| P12 | 54 | The test makes a change of the graph (add, update, replace, rename, remove, restart, late wiring) and proves it with a record that arrives. Nothing shows a wrong state; see "Not confirmed" in part f. | `run_node`. | `component_identity::running_and_stopped_renames_preserve_object_wiring_progress_and_node_uuid` |

How sure: P1 to P8 are read from the message and the test. P9 to P12 are read from the test source (it sends or awaits a record, or needs one of the named events); I did not trace each run.

### The race

`reconciliation_order::a_chain_is_built_and_removed_in_data_order` (`lib/tests/management`) passed in the full run and failed in both management runs. By itself it failed 5 of 8 times: `StartAfterBinds` and `ReadersStartFirst`. In the chain 10 to 60, sources first, component 60 starts before the connection 50 to 40 is bound.

- Likely mechanism, from reading: `connecting` (`controller/dependencies.rs`) holds the starts of a part of the graph while a component in it is being created, or while a connection between two **Created** ends is not bound. A component just built, with an input that is required and not bound, is published Blocked (`controller/completion.rs`), so for a moment its connection counts for neither rule, and the others may start.
- Proof that timing decides: with one line put back in `construct_pipe`, an empty `tokio::spawn` that is awaited as the old pipe construction was, it failed 0 of 30 times. I took that line out again, so the tree is what the full run measured.
- Not decided: whether to repair `connecting` or to put the empty task back until then. Until one is done, this test is intermittent on the still graph.

### All tests of P1 to P12

- **P1** (18). graph: `component_description::binding_an_incompatible_edge_later_fails_without_rejecting_the_change`, `component_description::binding_follows_the_relay_of_starting_state_current_thread`, `component_description::binding_follows_the_relay_of_starting_state_multi_thread`, `component_description::changing_either_side_clears_the_failure_current_thread`, `component_description::changing_either_side_clears_the_failure_multi_thread`, `component_description::constructed_components_declare_through_their_instance`, `component_description::incompatible_edge_fails_on_its_subscriber_current_thread`, `component_description::incompatible_edge_fails_on_its_subscriber_multi_thread`, `component_description::queries_declare_through_their_state_store`; lib (unit): `graph::engine::port_progress::tests::catch_up::a_subscriber_that_cannot_catch_up_is_refused_at_bind`; recovery: `bootstrap_binding::a_paired_provider_on_the_wrong_source_is_refused_when_the_edge_binds`, `bootstrap_binding::a_provider_serving_a_sources_namespace_needs_a_source_relation`, `bootstrap_binding::a_query_local_provider_serves_the_single_source_its_subscriber_reads`, `bootstrap_binding::a_quiescent_input_refuses_a_durable_provider_before_any_snapshot`, `bootstrap_binding::a_snapshot_with_other_element_identities_than_its_source_is_refused`, `bootstrap_binding::a_source_relaying_a_durable_provider_to_a_quiescent_input_is_refused`, `bootstrap_binding::a_source_requiring_coordination_refuses_an_unpaired_provider`, `bootstrap_binding::shared_cut_refuses_independent_reads_but_not_an_unused_or_live_only_input`
- **P2** (7). lifecycle: `runtime_lifecycle::partial_provider_setup_retains_good_bindings_until_scoped_cleanup`, `runtime_lifecycle::provider_failure_before_start_is_visible_and_terminal`; reconciliation: `controller::explicit_creation_dependency_blocks_when_its_required_instance_is_unrealized`, `controller::failed_optional_binding_never_becomes_available_idle_or_exhausted`, `controller::independent_branch_survives_partial_binding_creation_failure`, `reconciliation::owned_pipe_faults::current_thread`, `reconciliation::owned_pipe_faults::multi_thread`
- **P3** (13). graph: `graph_dataflow::a_durable_output_with_nowhere_to_keep_its_incarnation_is_refused`; lib (unit): `graph::engine::port_progress::tests::a_producers_progress_must_be_its_own_port_view`; recovery: `input_progress::invalid_volatile_input_roles_scopes_and_double_publication_are_rejected`, `recovery_contracts::activation_cannot_change_a_validated_contract_before_processing`, `recovery_contracts::deferred_contract_checked_before_activation_current_thread`, `recovery_contracts::deferred_contract_checked_before_activation_multi_thread`, `recovery_contracts::host_subscriptions_and_missing_dependencies_are_not_omitted`, `recovery_contracts::live_assertion_changes_current_thread`, `recovery_contracts::live_assertion_changes_multi_thread`, `recovery_contracts::memory_replay_and_process_restart_are_different_requirements`, `recovery_contracts::replacement_checks_actual_contract_before_resuming_existing_subscribers`; transactions: `transaction_model::publication_assertion_rejects_unbinding_its_output_before_mutation`, `transaction_model::stateful_intermediates_and_matching_progress_names_do_not_prove_recovery`
- **P4** (1). lib (unit): `graph::engine::controller::reconcile::tests::failed_reconciliation_retains_boundary_and_resume_failures`
- **P5** (1). lib (unit): `graph::engine::controller::reconcile::tests::failed_commit_preflight_preserves_slots_bindings_counters_and_publications`
- **P6** (2). lib (unit): `graph::engine::controller::tests::execution_regression::cleanup_preserves_actual_progress_owners_current_thread`, `graph::engine::controller::tests::execution_regression::cleanup_preserves_actual_progress_owners_multi_thread`
- **P7** (3). observability: `graph_observability::queue_edge_info_names_both_ends_of_each_bound_edge`, `graph_observability::queue_edge_info_reports_each_producer_of_a_shared_input_queue`, `graph_observability::queue_edge_info_reports_plain_edge_queues`
- **P8** (34). lib (unit): `graph::engine::port_progress::tests::catch_up::a_crash_during_catch_up_recovers_cleanly::current_thread`, `graph::engine::port_progress::tests::catch_up::a_crash_during_catch_up_recovers_cleanly::multi_thread`, `graph::engine::port_progress::tests::catch_up::a_replaced_subscriber_catches_up_from_its_saved_position::current_thread`, `graph::engine::port_progress::tests::catch_up::a_replaced_subscriber_catches_up_from_its_saved_position::multi_thread`, `graph::engine::port_progress::tests::catch_up::a_restarted_relay_passes_on_what_it_skipped::current_thread`, `graph::engine::port_progress::tests::catch_up::a_restarted_relay_passes_on_what_it_skipped::multi_thread`, `graph::engine::port_progress::tests::catch_up::a_returning_subscriber_catches_up_from_its_providers_history::current_thread`, `graph::engine::port_progress::tests::catch_up::a_returning_subscriber_catches_up_from_its_providers_history::multi_thread`, `graph::engine::port_progress::tests::catch_up::a_returning_subscriber_catches_up_through_a_reread::current_thread`, `graph::engine::port_progress::tests::catch_up::a_returning_subscriber_catches_up_through_a_reread::multi_thread`, `graph::engine::port_progress::tests::catch_up::a_returning_subscriber_catches_up_through_a_reread_over_broadcast_pipes::current_thread`, `graph::engine::port_progress::tests::catch_up::a_returning_subscriber_catches_up_through_a_reread_over_broadcast_pipes::multi_thread`, `graph::engine::port_progress::tests::catch_up::a_subscriber_behind_a_running_relay_catches_up_through_a_reread::current_thread`, `graph::engine::port_progress::tests::catch_up::a_subscriber_behind_a_running_relay_catches_up_through_a_reread::multi_thread`, `graph::engine::port_progress::tests::catch_up::a_subscriber_on_two_paths_catches_up_when_only_the_relay_was_stopped::current_thread`, `graph::engine::port_progress::tests::catch_up::a_subscriber_on_two_paths_catches_up_when_only_the_relay_was_stopped::multi_thread`, `graph::engine::port_progress::tests::catch_up::a_subscriber_on_two_paths_gets_every_change_once_on_each_at_its_own_pace::current_thread`, `graph::engine::port_progress::tests::catch_up::a_subscriber_on_two_paths_gets_every_change_once_on_each_at_its_own_pace::multi_thread`, `graph::engine::port_progress::tests::catch_up::a_subscriber_on_two_paths_meets_its_recovery_assertion_across_a_restart::current_thread`, `graph::engine::port_progress::tests::catch_up::a_subscriber_on_two_paths_meets_its_recovery_assertion_across_a_restart::multi_thread`, `graph::engine::port_progress::tests::catch_up::a_subscriber_on_two_paths_recovers_each_path_after_a_crash::current_thread`, `graph::engine::port_progress::tests::catch_up::a_subscriber_on_two_paths_recovers_each_path_after_a_crash::multi_thread`, `graph::engine::port_progress::tests::catch_up::history_gone_fails_only_that_subscriber_under_strict::current_thread`, `graph::engine::port_progress::tests::catch_up::history_gone_fails_only_that_subscriber_under_strict::multi_thread`, `graph::engine::port_progress::tests::catch_up::history_gone_resets_only_that_subscriber_under_auto_reset::current_thread`, `graph::engine::port_progress::tests::catch_up::history_gone_resets_only_that_subscriber_under_auto_reset::multi_thread`, `graph::engine::port_progress::tests::catch_up::multisource_recovery_keeps_committed_rows_when_only_one_checkpoint_is_missing::current_thread`, `graph::engine::port_progress::tests::catch_up::multisource_recovery_keeps_committed_rows_when_only_one_checkpoint_is_missing::multi_thread`, `graph::engine::port_progress::tests::catch_up::subscription_property::random_subscription_changes_leave_every_other_subscriber_exact_current_thread`, `graph::engine::port_progress::tests::catch_up::subscription_property::random_subscription_changes_leave_every_other_subscriber_exact_multi_thread`, `graph::engine::port_progress::tests::catch_up::two_returning_subscribers_pin_the_oldest_position::current_thread`, `graph::engine::port_progress::tests::catch_up::two_returning_subscribers_pin_the_oldest_position::multi_thread`, `graph::runtime::tests::output_catalogue::persistent_query_inputs_replay_missed_changes_and_report_retention_gaps::case_2_auto_reset`; recovery: `graph_bootstrap::provider_state_is_retained_by_a_persistent_subscriber_and_replayed`
- **P9** (13). lib (unit): `graph::runtime::tests::group_lifecycle::stop_during_failure_cleanup_current_thread`, `graph::runtime::tests::group_lifecycle::stop_during_failure_cleanup_multi_thread`; lifecycle: `failure_policy::errors_keep_nodes_controller_siblings_and_control_requests_usable_current_thread`, `failure_policy::errors_keep_nodes_controller_siblings_and_control_requests_usable_multi_thread`, `runtime_lifecycle::processing_errors_are_visible_without_stopping_independent_components`, `task_execution::retained_processing_and_control_panics::current_thread`, `task_execution::retained_processing_and_control_panics::multi_thread`; reconciliation: `controller::a_failed_subscriber_fences_only_the_producer_that_requested_it`, `controller::a_processing_failure_is_stopped_before_it_is_failed`, `controller::a_retry_of_a_processing_failure_starts_the_same_object_again`, `controller::explicit_failure_propagation_stops_only_its_dependent_closure`, `controller::source_failure_is_not_eof::current_thread`, `controller::source_failure_is_not_eof::multi_thread`
- **P10** (10). lifecycle: `runtime_lifecycle::clean_restart_creates_fresh_provider_instances_and_old_controls_are_inert`, `runtime_lifecycle::clean_restart_retains_sequence_state_and_rejects_regression`, `runtime_lifecycle::cleanup_deadline_polls_all_hooks_and_reports_incomplete_cleanup`, `runtime_lifecycle::finite_drain_restarts_retained_components_with_fresh_pipes_and_controls`, `runtime_lifecycle::stale_senders_stay_closed_across_clean_restart`, `runtime_lifecycle::stop_errors_are_retained_and_cleanup_retry_is_not_restart`; reconciliation: `deployment::explicit_disposal_cleans_owned_resources_but_never_borrowed_resources`, `deployment::failed_resource_cleanup_is_visible_and_explicitly_retryable`, `reconciliation::binding_generations_do_not_regress_after_live_rebinds_and_a_new_run`, `reconciliation::exhausted_source_restart_and_replacement_resume_its_subscriber_and_closed_pipes`
- **P11** (25). lib (unit): `graph::runtime::tests::query_quiescence_current_thread`, `graph::runtime::tests::query_quiescence_multi_thread`; lifecycle: `graceful_stop::durable::stop_cannot_cancel_a_durable_continuation_between_output_and_its_checkpoint_commit`, `graceful_stop::graceful_deadline_refuses_stop_without_aborting_the_in_flight_handler`, `graceful_stop::stop_drains_admitted_work_and_restarts_without_loss_current_thread`, `graceful_stop::stop_drains_admitted_work_and_restarts_without_loss_multi_thread`, `runtime_lifecycle::cancellation_interrupts_calls_multi_thread`, `runtime_lifecycle::cancellation_interrupts_component_calls_without_locks`, `runtime_lifecycle::drop_closes_old_senders_before_explicit_async_cleanup`, `runtime_lifecycle::drop_retains_cleanup_ownership_without_detached_operations`, `runtime_lifecycle::full_queue_stop_and_stale_sender_current_thread`, `runtime_lifecycle::full_queue_stop_and_stale_sender_multi_thread`, `runtime_lifecycle::one_slow_fanout_branch_does_not_prevent_whole_graph_cancellation`, `task_execution::disjoint_control_during_graceful_drain::current_thread`, `task_execution::disjoint_control_during_graceful_drain::multi_thread`, `task_execution::force_joins_idle_peer_control::current_thread`, `task_execution::force_joins_idle_peer_control::multi_thread`, `task_execution::paused_reaction_receives_nothing_until_resumed::current_thread`, `task_execution::paused_reaction_receives_nothing_until_resumed::multi_thread`, `task_execution::scoped_force_cancellation::current_thread`, `task_execution::scoped_force_cancellation::multi_thread`; pipes: `reaction_batching::graceful_stop_flushes_a_partial_batch_waits_for_effects_and_restarts`; reconciliation: `reconciliation::drain_waits_for_handling_and_failed_cleanup_retains_desired_ownership_for_retry`, `reconciliation::multi_hop_drain::current_thread`, `reconciliation::multi_hop_drain::multi_thread`
- **P12** (54). graph: `component_identity::running_and_stopped_renames_preserve_object_wiring_progress_and_node_uuid`, `topology::imported_external_components_must_be_supplied_and_execute_in_a_fresh_graph`; lifecycle: `worker_failures::idle_worker_failure_fails_the_node_current_thread`, `worker_failures::idle_worker_failure_fails_the_node_multi_thread`; management: `reconciliation_order::the_catalogue_on_a_running_instance`; pipes: `reaction_delivery_failures::a_stalled_reaction_is_rebound_without_waiting_for_a_drain`; reconciliation: `addition_control::control_notifications_bypass_a_full_data_pipe_and_a_blocked_data_handler`, `addition_control::individual_source_continuous_model_reaction_additions_can_be_connected_incrementally`, `controller::ready_continuation_control_commands::current_thread`, `controller::ready_continuation_control_commands::multi_thread`, `controller::ready_output_burst_work_budget::current_thread`, `controller::ready_output_burst_work_budget::multi_thread`, `controller::ready_source_control_commands::current_thread`, `controller::ready_source_control_commands::multi_thread`, `controller::ready_source_work_budget::current_thread`, `controller::ready_source_work_budget::multi_thread`, `controller::restart_port_floors::current_thread`, `controller::restart_port_floors::multi_thread`, `deferred_dependencies::required_connections_wait_for_later_producers_and_roundtrip_current_thread`, `deferred_dependencies::required_connections_wait_for_later_producers_and_roundtrip_multi_thread`, `deferred_dependencies::unbound_stream_waits_and_rejects_early_connection_current_thread`, `deferred_dependencies::unbound_stream_waits_and_rejects_early_connection_multi_thread`, `deferred_dependencies::unconnected_nodes_start_and_accept_late_wiring_current_thread`, `deferred_dependencies::unconnected_nodes_start_and_accept_late_wiring_multi_thread`, `reconciliation::a_refused_update_is_the_failure_of_a_started_component`, `reconciliation::committed_startup_timeout::current_thread`, `reconciliation::committed_startup_timeout::multi_thread`, `reconciliation::disjoint_start_during_committed_reconciliation::current_thread`, `reconciliation::disjoint_start_during_committed_reconciliation::multi_thread`, `reconciliation::live_add_remove::current_thread`, `reconciliation::live_add_remove::multi_thread`, `reconciliation::owned_metadata_retirement::current_thread`, `reconciliation::owned_metadata_retirement::multi_thread`, `reconciliation::owned_preflight_faults::current_thread`, `reconciliation::owned_preflight_faults::multi_thread`, `reconciliation::owned_reconfiguration_and_disjoint_commands::current_thread`, `reconciliation::owned_reconfiguration_and_disjoint_commands::multi_thread`, `reconciliation::owned_reconfiguration_panic_boundaries::current_thread`, `reconciliation::owned_reconfiguration_panic_boundaries::multi_thread`, `reconciliation::owned_retirement_faults::current_thread`, `reconciliation::owned_retirement_faults::multi_thread`, `reconciliation::partial_resource_cleanup_keeps_revoked_bindings_quiesced_until_explicit_replacement`, `reconciliation::permissible_orphan_is_visible_exportable_and_can_be_rebound`, `reconciliation::reaction_replacement::current_thread`, `reconciliation::reaction_replacement::multi_thread`, `reconciliation::rebind_revokes_old_sender_after_handling_admitted_work_without_restarting_endpoints`, `reconciliation::replacing_a_producer_with_a_new_stream_starts_an_independent_sequence`, `reconciliation::retained_reconciliation::current_thread`, `reconciliation::retained_reconciliation::multi_thread`, `reconciliation::retryable_creation_is_reconstructed_but_terminal_failure_requires_spec_change`, `reconciliation::supplied_component_receives_declared_bindings_only_when_opted_in`, `reconciliation::supported_in_place_update_changes_behavior_without_reconstruction_or_upstream_restart`, `reconciliation::sustained_multihop_churn::current_thread`, `reconciliation::sustained_multihop_churn::multi_thread`

## e. Every body changed (23, and the `allow` in `lib/src/lib.rs`)

**Signals that the still graph gives** (the plumbing needs them):

| place | what the data path gave | what is given now |
|---|---|---|
| `install_pipe`, `controller/wiring.rs` | the control of the pipe, kept in `PipeGuard`; `unbind_retiring` (`reconcile/commit.rs`) knows a bound connection by that entry | an entry with an empty control that is always idle |
| `construct_pipe`, `controller/wiring.rs` | the end of the construction of a pipe | at once |
| `advance_drains`, `controller/drain.rs` | "this component handled all its producers sent" | at once; producers still pause before subscribers |
| `begin_drain`, `controller/drain.rs` | "admission is fenced and every pipe is idle" (feedback phase) | no such phase |
| `execute_reserved`, `reconcile/execute.rs` | "each changing connection is drained", before the pause of its subscriber | at once; the pauses and their order stay |
| `assign_output_incarnations`, `flow.rs` | the kept or recorded incarnation of an output, which sources read in `start` | a new number from the counter of the process |
| `run_node`, `processing.rs` | the Process operation ends when it is told to stop | the same, by waiting only for that |

**Bodies that now do nothing or let everything pass:**

| place | what it did |
|---|---|
| `check_edge_compatibility`, `controller/compatibility.rs` | matched the claims of the two ends, the pipe, the starting state and the catch-up |
| `launch.rs`, list of journals | named the journals that a rebuilt component reads again |
| `launch.rs`, before `start` | compared bound progress and admission, started the input progress |
| `launch.rs`, `StartContext` | carried state subscribers, retained inputs, sequence floors, persistent connections, rebuild destinations; now only the unconnected-inputs fact and the incarnations |
| `launch.rs`, after `start` | refused a start that changed admission or input progress |
| `verify_recovery`, `reconcile/execute.rs` | reported recovery requirements that the committed graph did not meet |
| `validate_output_bindings`, `reconcile/prepare.rs` | refused a change that moved the destinations of retained output |
| `prepare`, `reconcile/prepare.rs` | refused a change under which a recovery requirement was not met |
| `validate_recovery`, `engine.rs` | assessed each requirement; still checks that the subscriber is known and the guarantees are not empty |
| `validate_recovery_activation`, `engine.rs` | refused a start or a run for a recovery requirement or an input progress |
| `validate_source_progress`, `validation.rs` | refused a source whose progress was not its own port view |
| `validate_admission`, `validation.rs` | refused a source whose admission journal was not the channel of each connection |
| `start_subscriber`, `edge_delivery.rs` | switched inputs on, bound positions, asked for re-reads |
| `refresh_port_views`, `port_progress.rs` | made each producer's view of its subscribers' positions |
| `reached_channels`, `flow.rs` | listed the persistent channels an output reaches |
| `bind_output_destinations`, `flow.rs` | gave a model the destinations of its retained output |

`run_node`: Service runs as before; every other role lets go of its start work and waits to be told to stop.

## f. What a later step must know

**Cannot be body-only**
- The clean-up at a shutdown (`controller/shutdown.rs`) orders itself by the replay progress of the flow (P6). The new flow needs another reason for that order, or the order goes.
- `start` hooks of queries and of test components read the starting state from `StartContext` (P8). Where that read goes is a change of the hook's contract.
- The end of a source ends a finite run (P10). The still graph has no such event, and giving it would change published states.
- The boundary drain also found a component whose object was held elsewhere, by taking the producer's object (P4). Without it the same fault is found one step later, in another phase.

**Left as it was, though it belongs to the flow**
- `bind_inputs`, `bind_bootstrap` and `bind_test_support` are still called.
- The admission mailbox is still activated, and nobody binds it.
- The stamps of outputs are still worked out.
- The validation of pipe providers and their resources in `prepare`, and `validate_edge_contract` at definition time, still run: waits read the resources of a connection.
- The erasure of admission data, and `PipeGuard` as a parameter everywhere, are untouched.

**I am not sure of**
- `StartContext` with `with_unconnected_inputs` kept. I hold it for a plumbing fact.
- The new incarnation at each start. The old code kept a durable output's number; one test expects the refusal when there is nowhere to keep it (P3).
- `install_pipe` no longer takes the objects of the two components, so it no longer waits for, or fails on, an object that is in use.
- The failed bind of a pipe (P2, 7 tests) has no cause left. If the new flow has no pipes that can fail, these tests lose their subject.

**Not confirmed**
- P12: that each of these tests would pass up to its first record. Most give only "deadlocked" with no line. The safety net covers the same changes without records.
- `reconciliation_order::the_catalogue_on_a_running_instance` ends by itself after 265 s and fails 26 of its cases. The first fails with "no alert arrived". A case that fails there does not take its change back, so the next case starts from a wrong definition and fails on that. I read the other cases as this chain; I did not run them one by one. The same catalogue on a stopped instance passes.
- Whether the race could show on the old code. It passed there in the run before the edit.

**Surprises**
- `run_node` has no signal back to the controller except its end, and nothing in the safety net needs that end.
- Builds waited on the system, not on the compiler. `syspolicyd` used 272% processor while each `rustc` sat at 0% in `dlopen`. Of the 1,638 s of the full run, 1,052 s was the build, about 140 s was the start of the test programs, and 444 s was the tests.
