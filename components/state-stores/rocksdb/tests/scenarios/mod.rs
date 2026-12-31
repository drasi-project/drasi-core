// Copyright 2024 The Drasi Authors.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! The scenarios that run on the indexes of a component wherever they are. The test
//! program says where, with its own `RocksDbQueryConfig`.

use crate::RocksDbQueryConfig;

mod optional_match {
    use super::RocksDbQueryConfig;
    use serial_test::serial;
    use shared_tests::use_cases::optional_match;

    #[tokio::test]
    #[serial]
    async fn optional_match() {
        optional_match::optional_match(&RocksDbQueryConfig::new()).await;
    }

    #[tokio::test]
    #[serial]
    async fn optional_match_aggregating() {
        optional_match::optional_match_aggregating(&RocksDbQueryConfig::new()).await;
    }

    #[tokio::test]
    #[serial]
    async fn multi_optional_match() {
        optional_match::multi_optional_match(&RocksDbQueryConfig::new()).await;
    }

    #[tokio::test]
    #[serial]
    async fn optional_match_identity_and_join_key_changes() {
        optional_match::optional_match_identity_and_join_key_changes(&RocksDbQueryConfig::new())
            .await;
    }
}

mod disconnected_match {
    use super::RocksDbQueryConfig;
    use serial_test::serial;
    use shared_tests::use_cases::disconnected_match;

    #[tokio::test]
    #[serial]
    async fn disconnected_optional_contexts_aggregate_coherently() {
        disconnected_match::disconnected_optional_contexts_aggregate_coherently(
            &RocksDbQueryConfig::new(),
        )
        .await;
    }

    #[tokio::test]
    #[serial]
    async fn disconnected_optional_lifecycle() {
        disconnected_match::disconnected_optional_lifecycle(&RocksDbQueryConfig::new()).await;
    }

    #[tokio::test]
    #[serial]
    async fn disconnected_mandatory_lifecycle() {
        disconnected_match::disconnected_mandatory_lifecycle(&RocksDbQueryConfig::new()).await;
    }

    #[tokio::test]
    #[serial]
    async fn disconnected_matching_reads_current_transaction_writes() {
        disconnected_match::disconnected_matching_reads_current_transaction_writes(
            &RocksDbQueryConfig::new(),
        )
        .await;
    }
}

mod temporal_retractions {
    use super::RocksDbQueryConfig;
    use serial_test::serial;
    #[tokio::test]
    #[serial]
    async fn shared_context_future_hints_retract_actual_contributions() {
        shared_tests::use_cases::temporal_retractions::shared_context_future_hints_retract_actual_contributions(&RocksDbQueryConfig::new()).await;
    }
}

mod held_conditions {
    use super::RocksDbQueryConfig;
    use serial_test::serial;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[serial]
    async fn an_update_that_keeps_the_condition_true_keeps_its_clock() {
        let test_config = RocksDbQueryConfig::new();
        held_conditions::an_update_that_keeps_the_condition_true_keeps_its_clock(&test_config)
            .await;
    }

    #[tokio::test]
    #[serial]
    async fn a_false_evaluation_or_a_delete_resets_the_clock() {
        let test_config = RocksDbQueryConfig::new();
        held_conditions::a_false_evaluation_or_a_delete_resets_the_clock(&test_config).await;
    }
}

mod building_comfort {
    use super::RocksDbQueryConfig;
    use serial_test::serial;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[serial]
    async fn building_comfort_use_case() {
        let test_config = RocksDbQueryConfig::new();
        building_comfort::building_comfort_use_case(&test_config).await;
    }

    #[tokio::test]
    #[serial]
    async fn projected_floor_alert_snapshot_clears_after_reset() {
        let test_config = RocksDbQueryConfig::new();
        building_comfort::snapshots::projected_floor_alert_snapshot_clears_after_reset(
            &test_config,
        )
        .await;
    }

    #[tokio::test]
    #[serial]
    async fn projected_building_alert_snapshot_clears_after_reset() {
        let test_config = RocksDbQueryConfig::new();
        building_comfort::snapshots::projected_building_alert_snapshot_clears_after_reset(
            &test_config,
        )
        .await;
    }

    #[tokio::test]
    #[serial]
    async fn projected_alert_snapshots_track_room_deletion() {
        let test_config = RocksDbQueryConfig::new();
        building_comfort::snapshots::projected_alert_snapshots_track_room_deletion(&test_config)
            .await;
    }

    #[tokio::test]
    #[serial]
    async fn projected_alert_snapshots_respect_boundaries() {
        let test_config = RocksDbQueryConfig::new();
        building_comfort::snapshots::projected_alert_snapshots_respect_boundaries(&test_config)
            .await;
    }

    #[tokio::test]
    #[serial]
    async fn projected_floor_alert_snapshot_tracks_room_migration() {
        let test_config = RocksDbQueryConfig::new();
        building_comfort::snapshots::projected_floor_alert_snapshot_tracks_room_migration(
            &test_config,
        )
        .await;
    }
}

mod curbside_pickup {
    use super::RocksDbQueryConfig;
    use serial_test::serial;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[serial]
    async fn order_ready_then_vehicle_arrives() {
        let test_config = RocksDbQueryConfig::new();
        curbside_pickup::order_ready_then_vehicle_arrives(&test_config).await;
    }

    #[tokio::test]
    #[serial]
    async fn vehicle_arrives_then_order_ready() {
        let test_config = RocksDbQueryConfig::new();
        curbside_pickup::vehicle_arrives_then_order_ready(&test_config).await;
    }

    #[tokio::test]
    #[serial]
    async fn vehicle_arrives_then_order_ready_duplicate() {
        let test_config = RocksDbQueryConfig::new();
        curbside_pickup::vehicle_arrives_then_order_ready_duplicate(&test_config).await;
    }

    #[tokio::test]
    #[serial]
    async fn join_property_removed_removes_joined_row() {
        let test_config = RocksDbQueryConfig::new();
        curbside_pickup::join_property_removed_removes_joined_row(&test_config).await;
    }
}

mod incident_alert {
    use super::RocksDbQueryConfig;
    use serial_test::serial;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[serial]
    pub async fn incident_alert() {
        let test_config = RocksDbQueryConfig::new();
        incident_alert::incident_alert(&test_config).await;
    }
}

mod min_value {
    use super::RocksDbQueryConfig;
    use serial_test::serial;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[serial]
    pub async fn min_value() {
        let test_config = RocksDbQueryConfig::new();
        min_value::min_value(&test_config).await;
    }

    #[tokio::test]
    #[serial]
    pub async fn min_and_max_of_negative_fractions() {
        let test_config = RocksDbQueryConfig::new();
        min_value::min_and_max_of_negative_fractions(&test_config).await;
    }
}

mod overdue_invoice {
    use super::RocksDbQueryConfig;
    use serial_test::serial;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[serial]
    pub async fn overdue_invoice() {
        let test_config = RocksDbQueryConfig::new();
        overdue_invoice::overdue_invoice(&test_config).await;
    }

    #[tokio::test]
    #[serial]
    pub async fn overdue_count_persistent() {
        let test_config = RocksDbQueryConfig::new();
        overdue_invoice::overdue_count_persistent(&test_config).await;
    }
}

mod sensor_heartbeat {
    use super::RocksDbQueryConfig;
    use serial_test::serial;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[serial]
    pub async fn not_reported() {
        let test_config = RocksDbQueryConfig::new();
        sensor_heartbeat::not_reported(&test_config).await;
    }

    #[tokio::test]
    #[serial]
    pub async fn percent_not_reported() {
        let test_config = RocksDbQueryConfig::new();
        sensor_heartbeat::percent_not_reported(&test_config).await;
    }
}

mod temporal_retrieval {
    use super::RocksDbQueryConfig;
    use serial_test::serial;
    use shared_tests::temporal_retrieval::get_version_by_timestamp;
    use shared_tests::temporal_retrieval::get_versions_by_timerange;

    #[tokio::test]
    #[serial]
    async fn get_version_by_timestamp() {
        let test_config = RocksDbQueryConfig::new();
        get_version_by_timestamp::get_version_by_timestamp(&test_config).await;
    }

    #[tokio::test]
    #[serial]
    async fn get_versions_by_range() {
        let test_config = RocksDbQueryConfig::new();
        get_versions_by_timerange::get_versions_by_timerange(&test_config).await;
    }

    #[tokio::test]
    #[serial]
    async fn get_versions_by_range_with_initial_value() {
        let test_config = RocksDbQueryConfig::new();
        get_versions_by_timerange::get_versions_by_timerange_with_initial_value_flag(&test_config)
            .await;
    }
}

mod greater_than_a_threshold {
    use super::RocksDbQueryConfig;
    use serial_test::serial;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[serial]
    pub async fn greater_than_a_threshold() {
        let test_config = RocksDbQueryConfig::new();
        greater_than_a_threshold::greater_than_a_threshold(&test_config).await;
    }

    #[tokio::test]
    #[serial]
    pub async fn greater_than_a_threshold_by_customer() {
        let test_config = RocksDbQueryConfig::new();
        greater_than_a_threshold::greater_than_a_threshold_by_customer(&test_config).await;
    }
}

mod linear_regression {
    use super::RocksDbQueryConfig;
    use serial_test::serial;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[serial]
    async fn linear_gradient() {
        let test_config = RocksDbQueryConfig::new();
        linear_regression::linear_gradient(&test_config).await;
    }
}

mod index {
    use super::RocksDbQueryConfig;
    use serial_test::serial;

    #[tokio::test]
    #[serial]
    async fn future_queue_push_always() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (fqi, sc) = test_config.build_future_queue(&query_id).await;
        shared_tests::index::future_queue::push_always(&fqi, &sc).await;
    }

    #[tokio::test]
    #[serial]
    async fn future_queue_push_not_exists() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (fqi, sc) = test_config.build_future_queue(&query_id).await;
        shared_tests::index::future_queue::push_not_exists(&fqi, &sc).await;
    }

    #[tokio::test]
    #[serial]
    async fn future_queue_clear_removes_all() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (fqi, sc) = test_config.build_future_queue(&query_id).await;
        shared_tests::index::future_queue::clear_removes_all(&fqi, &sc).await;
    }

    #[tokio::test]
    #[serial]
    async fn future_queue_push_overwrite() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (fqi, sc) = test_config.build_future_queue(&query_id).await;
        shared_tests::index::future_queue::push_overwrite(&fqi, &sc).await;
    }

    #[tokio::test]
    #[serial]
    async fn future_queue_same_due_time_entries_are_tracked_separately() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (fqi, sc) = test_config.build_future_queue(&query_id).await;
        shared_tests::index::future_queue::same_due_time_entries_are_tracked_separately(&fqi, &sc)
            .await;
    }

    #[tokio::test]
    #[serial]
    async fn element_index_a_step_moves_a_node_between_joins() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (elements, sc) = test_config.build_element_index(&query_id).await;
        shared_tests::index::element_index::a_step_moves_a_node_between_joins(&elements, &sc).await;
    }

    #[tokio::test]
    #[serial]
    async fn future_queue_a_step_sees_what_it_pushed() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (fqi, sc) = test_config.build_future_queue(&query_id).await;
        shared_tests::index::future_queue::a_step_sees_what_it_pushed(&fqi, &sc).await;
    }

    #[tokio::test]
    #[serial]
    async fn future_queue_a_step_pops_only_what_is_due() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (fqi, sc) = test_config.build_future_queue(&query_id).await;
        shared_tests::index::future_queue::a_step_pops_only_what_is_due(&fqi, &sc).await;
    }

    #[tokio::test]
    #[serial]
    async fn future_queue_a_step_pushes_again_what_it_popped() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (fqi, sc) = test_config.build_future_queue(&query_id).await;
        shared_tests::index::future_queue::a_step_pushes_again_what_it_popped(&fqi, &sc).await;
    }

    #[tokio::test]
    #[serial]
    async fn future_queue_an_undone_step_leaves_the_queue_as_it_was() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (fqi, sc) = test_config.build_future_queue(&query_id).await;
        shared_tests::index::future_queue::an_undone_step_leaves_the_queue_as_it_was(&fqi, &sc)
            .await;
    }

    #[tokio::test]
    #[serial]
    async fn element_index_a_step_clears_the_elements() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (subject, sc) = test_config.build_element_index(&query_id).await;
        shared_tests::index::element_index::a_step_clears_the_elements(&subject, &sc).await;
    }

    #[tokio::test]
    #[serial]
    async fn archive_index_an_archive_keeps_the_elements_apart() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (subject, sc) = test_config.build_element_index(&query_id).await;
        shared_tests::index::element_index::an_archive_keeps_the_elements_apart(&subject, &sc)
            .await;
    }

    #[tokio::test]
    #[serial]
    async fn archive_index_a_step_clears_the_archive() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (subject, sc) = test_config.build_element_index(&query_id).await;
        shared_tests::index::element_index::a_step_clears_the_archive(&subject, &sc).await;
    }

    #[tokio::test]
    #[serial]
    async fn element_index_ids_that_join_to_one_text_name_two_elements() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (subject, sc) = test_config.build_element_index(&query_id).await;
        shared_tests::index::element_index::ids_that_join_to_one_text_name_two_elements(
            &subject, &sc,
        )
        .await;
    }

    #[tokio::test]
    #[serial]
    async fn element_index_names_that_join_to_one_text_are_two_join_keys() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (subject, sc) = test_config.build_element_index(&query_id).await;
        shared_tests::index::element_index::names_that_join_to_one_text_are_two_join_keys(
            &subject, &sc,
        )
        .await;
    }

    #[tokio::test]
    #[serial]
    async fn element_index_a_join_compares_whole_values() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (subject, sc) = test_config.build_element_index(&query_id).await;
        shared_tests::index::element_index::a_join_compares_whole_values(&subject, &sc).await;
    }

    #[tokio::test]
    #[serial]
    async fn archive_index_ids_that_join_to_one_text_have_their_own_versions() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (subject, sc) = test_config.build_element_index(&query_id).await;
        shared_tests::index::element_index::ids_that_join_to_one_text_have_their_own_versions(
            &subject, &sc,
        )
        .await;
    }

    #[tokio::test]
    #[serial]
    async fn archive_index_an_archive_has_one_version_for_each_time() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (subject, sc) = test_config.build_element_index(&query_id).await;
        shared_tests::index::element_index::an_archive_has_one_version_for_each_time(&subject, &sc)
            .await;
    }

    #[tokio::test]
    #[serial]
    async fn result_index_keys_that_join_to_one_text_have_their_own_values() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (subject, sc) = test_config.build_result_index(&query_id).await;
        shared_tests::index::result_index::keys_that_join_to_one_text_have_their_own_values(
            &subject, &sc,
        )
        .await;
    }

    #[tokio::test]
    #[serial]
    async fn result_index_a_set_has_its_numbers_in_order() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (subject, sc) = test_config.build_result_index(&query_id).await;
        shared_tests::index::result_index::a_set_has_its_numbers_in_order(&subject, &sc).await;
    }

    #[tokio::test]
    #[serial]
    async fn future_queue_parts_that_join_to_one_text_make_two_entries() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (subject, sc) = test_config.build_future_queue(&query_id).await;
        shared_tests::index::future_queue::parts_that_join_to_one_text_make_two_entries(
            &subject, &sc,
        )
        .await;
    }

    #[tokio::test]
    #[serial]
    async fn result_index_a_step_clears_the_results() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (subject, sc) = test_config.build_result_index(&query_id).await;
        shared_tests::index::result_index::a_step_clears_the_results(&subject, &sc).await;
    }

    #[tokio::test]
    #[serial]
    async fn future_queue_a_step_clears_the_queue() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (subject, sc) = test_config.build_future_queue(&query_id).await;
        shared_tests::index::future_queue::a_step_clears_the_queue(&subject, &sc).await;
    }

    #[tokio::test]
    #[serial]
    async fn future_queue_an_undone_push_is_forgotten() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (subject, sc) = test_config.build_future_queue(&query_id).await;
        shared_tests::index::future_queue::an_undone_push_is_forgotten(&subject, &sc).await;
    }
}

mod before {
    use super::RocksDbQueryConfig;
    use serial_test::serial;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[serial]
    async fn before_value() {
        let test_config = RocksDbQueryConfig::new();
        before::before_value(&test_config).await;
    }

    #[tokio::test]
    #[serial]
    async fn before_value_types() {
        let test_config = RocksDbQueryConfig::new();
        before::value_types(&test_config).await;
    }

    #[tokio::test]
    #[serial]
    async fn before_sum() {
        let test_config = RocksDbQueryConfig::new();
        before::before_sum(&test_config).await;
    }
}

mod prev_unique {
    use super::RocksDbQueryConfig;
    use serial_test::serial;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[serial]
    async fn prev_unique() {
        let test_config = RocksDbQueryConfig::new();
        prev_distinct::prev_unique(&test_config).await;
    }

    #[tokio::test]
    #[serial]
    async fn prev_unique_with_match() {
        let test_config = RocksDbQueryConfig::new();
        prev_distinct::prev_unique_with_match(&test_config).await;
    }
}

mod collect_aggregation {
    use super::RocksDbQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    async fn collect_based_aggregation_test() {
        let test_config = RocksDbQueryConfig::new();
        collect_aggregation::collect_based_aggregation_test(&test_config).await;
    }

    #[tokio::test]
    async fn simple_aggregation_test() {
        let test_config = RocksDbQueryConfig::new();
        collect_aggregation::simple_aggregation_test(&test_config).await;
    }

    #[tokio::test]
    async fn collect_with_filter() {
        let test_config = RocksDbQueryConfig::new();
        collect_aggregation::collect_with_filter_test(&test_config).await;
    }

    #[tokio::test]
    async fn collect_objects() {
        let test_config = RocksDbQueryConfig::new();
        collect_aggregation::collect_objects_test(&test_config).await;
    }

    #[tokio::test]
    async fn collect_mixed_types() {
        let test_config = RocksDbQueryConfig::new();
        collect_aggregation::collect_mixed_types_test(&test_config).await;
    }

    #[tokio::test]
    async fn multiple_collects() {
        let test_config = RocksDbQueryConfig::new();
        collect_aggregation::multiple_collects_test(&test_config).await;
    }
}

mod source_update_upsert {
    use super::RocksDbQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    async fn test_upsert_semantics() {
        let test_config = RocksDbQueryConfig::new();
        source_update_upsert::test_upsert_semantics(&test_config).await;
    }

    #[tokio::test]
    async fn test_partial_updates() {
        let test_config = RocksDbQueryConfig::new();
        source_update_upsert::test_partial_updates(&test_config).await;
    }

    #[tokio::test]
    async fn test_stateless_processing() {
        let test_config = RocksDbQueryConfig::new();
        source_update_upsert::test_stateless_processing(&test_config).await;
    }

    #[tokio::test]
    async fn test_query_matching() {
        let test_config = RocksDbQueryConfig::new();
        source_update_upsert::test_query_matching(&test_config).await;
    }

    #[tokio::test]
    async fn test_multiple_entities() {
        let test_config = RocksDbQueryConfig::new();
        source_update_upsert::test_multiple_entities(&test_config).await;
    }

    #[tokio::test]
    async fn test_relationship_upsert() {
        let test_config = RocksDbQueryConfig::new();
        source_update_upsert::test_relationship_upsert(&test_config).await;
    }

    #[tokio::test]
    async fn test_aggregation_with_upserts() {
        let test_config = RocksDbQueryConfig::new();
        source_update_upsert::test_aggregation_with_upserts(&test_config).await;
    }
}
