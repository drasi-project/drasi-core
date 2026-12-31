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

use std::sync::{Arc, Mutex};

use shared_tests::redis_helpers::{setup_shared_redis, RedisGuard};
use tokio::sync::OnceCell;

use async_trait::async_trait;

use drasi_core::{interface::ElementIndex, query::QueryBuilder};
use shared_tests::QueryTestConfig;

use drasi_state_store_garnet::{
    element_index::GarnetElementIndex, future_queue::GarnetFutureQueue,
    result_index::GarnetResultIndex, GarnetSessionControl, GarnetSessionState,
};

/// Shared Redis container for all tests in this file.
/// Each test uses unique query IDs so they don't interfere with each other.
/// The container is removed when the test process exits.
static SHARED_REDIS: OnceCell<RedisGuard> = OnceCell::const_new();

async fn shared_redis() -> &'static RedisGuard {
    SHARED_REDIS
        .get_or_init(|| async { setup_shared_redis().await })
        .await
}

struct GarnetQueryConfig {
    url: String,
    element_index: Mutex<Option<Arc<dyn ElementIndex>>>,
}

#[allow(clippy::unwrap_used)]
impl GarnetQueryConfig {
    pub async fn new() -> Self {
        let redis = shared_redis().await;
        let url = redis.url().to_string();
        GarnetQueryConfig {
            url,
            element_index: Mutex::new(None),
        }
    }

    pub async fn build_future_queue(
        &self,
        query_id: &drasi_core::ComponentId,
    ) -> (
        GarnetFutureQueue,
        Arc<dyn drasi_core::interface::SessionControl>,
    ) {
        let client = redis::Client::open(self.url.as_str()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = Arc::new(GarnetSessionControl::new(session_state.clone()));
        (
            GarnetFutureQueue::new(
                &drasi_core::interface::StorageScope::default(),
                query_id,
                connection,
                session_state,
            ),
            session_control,
        )
    }

    pub async fn build_element_index(
        &self,
        query_id: &drasi_core::ComponentId,
    ) -> (
        GarnetElementIndex,
        Arc<dyn drasi_core::interface::SessionControl>,
    ) {
        let client = redis::Client::open(self.url.as_str()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = Arc::new(GarnetSessionControl::new(session_state.clone()));
        let scope = drasi_core::interface::StorageScope::default();
        (
            GarnetElementIndex::new(&scope, query_id, connection, true, session_state),
            session_control,
        )
    }

    pub async fn build_result_index(
        &self,
        query_id: &drasi_core::ComponentId,
    ) -> (
        GarnetResultIndex,
        Arc<dyn drasi_core::interface::SessionControl>,
    ) {
        let client = redis::Client::open(self.url.as_str()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = Arc::new(GarnetSessionControl::new(session_state.clone()));
        let scope = drasi_core::interface::StorageScope::default();
        (
            GarnetResultIndex::new(&scope, query_id, connection, session_state),
            session_control,
        )
    }

    pub fn element_index(&self) -> Arc<dyn ElementIndex> {
        self.element_index.lock().unwrap().clone().unwrap()
    }
}

#[allow(clippy::unwrap_used)]
#[async_trait]
impl QueryTestConfig for GarnetQueryConfig {
    async fn config_query(&self, builder: QueryBuilder) -> QueryBuilder {
        log::info!("using in Garnet indexes");
        let query_id = drasi_core::ComponentId::generate();

        let client = redis::Client::open(self.url.as_str()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = Arc::new(GarnetSessionControl::new(session_state.clone()));

        let element_index = GarnetElementIndex::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection.clone(),
            true,
            session_state.clone(),
        );
        let ari = GarnetResultIndex::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection.clone(),
            session_state.clone(),
        );
        let fq = GarnetFutureQueue::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection,
            session_state,
        );

        let element_index = Arc::new(element_index);
        let archive_index = element_index.clone();

        *self.element_index.lock().unwrap() = Some(element_index.clone());

        builder
            .with_element_index(element_index)
            .with_archive_index(archive_index)
            .with_result_index(Arc::new(ari))
            .with_future_queue(Arc::new(fq))
            .with_session_control(session_control)
    }
}

mod optional_match {
    use super::GarnetQueryConfig;
    use shared_tests::use_cases::optional_match;

    #[tokio::test]
    async fn optional_match() {
        let config = GarnetQueryConfig::new().await;
        optional_match::optional_match(&config).await;
    }

    #[tokio::test]
    async fn optional_match_aggregating() {
        let config = GarnetQueryConfig::new().await;
        optional_match::optional_match_aggregating(&config).await;
    }

    #[tokio::test]
    async fn multi_optional_match() {
        let config = GarnetQueryConfig::new().await;
        optional_match::multi_optional_match(&config).await;
    }

    #[tokio::test]
    async fn optional_match_identity_and_join_key_changes() {
        let config = GarnetQueryConfig::new().await;
        optional_match::optional_match_identity_and_join_key_changes(&config).await;
    }
}

mod disconnected_match {
    use super::GarnetQueryConfig;
    use shared_tests::use_cases::disconnected_match;

    #[tokio::test]
    async fn disconnected_optional_contexts_aggregate_coherently() {
        let config = GarnetQueryConfig::new().await;
        disconnected_match::disconnected_optional_contexts_aggregate_coherently(&config).await;
    }

    #[tokio::test]
    async fn disconnected_optional_lifecycle() {
        let config = GarnetQueryConfig::new().await;
        disconnected_match::disconnected_optional_lifecycle(&config).await;
    }

    #[tokio::test]
    async fn disconnected_mandatory_lifecycle() {
        let config = GarnetQueryConfig::new().await;
        disconnected_match::disconnected_mandatory_lifecycle(&config).await;
    }

    #[tokio::test]
    async fn disconnected_matching_reads_current_transaction_writes() {
        let config = GarnetQueryConfig::new().await;
        disconnected_match::disconnected_matching_reads_current_transaction_writes(&config).await;
    }
}

mod temporal_retractions {
    use super::GarnetQueryConfig;
    #[tokio::test]
    async fn shared_context_future_hints_retract_actual_contributions() {
        let config = GarnetQueryConfig::new().await;
        shared_tests::use_cases::temporal_retractions::shared_context_future_hints_retract_actual_contributions(&config).await;
    }
}

mod held_conditions {
    use super::GarnetQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    async fn an_update_that_keeps_the_condition_true_keeps_its_clock() {
        let config = GarnetQueryConfig::new().await;
        held_conditions::an_update_that_keeps_the_condition_true_keeps_its_clock(&config).await;
    }

    #[tokio::test]
    async fn a_false_evaluation_or_a_delete_resets_the_clock() {
        let config = GarnetQueryConfig::new().await;
        held_conditions::a_false_evaluation_or_a_delete_resets_the_clock(&config).await;
    }
}

mod building_comfort {
    use super::GarnetQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    async fn building_comfort_use_case() {
        let test_config = GarnetQueryConfig::new().await;
        building_comfort::building_comfort_use_case(&test_config).await;
        let element_index = test_config.element_index();
        element_index.clear().await.unwrap();
        println!("Element Index Cleared");
    }

    #[tokio::test]
    async fn projected_floor_alert_snapshot_clears_after_reset() {
        let test_config = GarnetQueryConfig::new().await;
        building_comfort::snapshots::projected_floor_alert_snapshot_clears_after_reset(
            &test_config,
        )
        .await;
    }

    #[tokio::test]
    async fn projected_building_alert_snapshot_clears_after_reset() {
        let test_config = GarnetQueryConfig::new().await;
        building_comfort::snapshots::projected_building_alert_snapshot_clears_after_reset(
            &test_config,
        )
        .await;
    }

    #[tokio::test]
    async fn projected_alert_snapshots_track_room_deletion() {
        let test_config = GarnetQueryConfig::new().await;
        building_comfort::snapshots::projected_alert_snapshots_track_room_deletion(&test_config)
            .await;
    }

    #[tokio::test]
    async fn projected_alert_snapshots_respect_boundaries() {
        let test_config = GarnetQueryConfig::new().await;
        building_comfort::snapshots::projected_alert_snapshots_respect_boundaries(&test_config)
            .await;
    }

    #[tokio::test]
    async fn projected_floor_alert_snapshot_tracks_room_migration() {
        let test_config = GarnetQueryConfig::new().await;
        building_comfort::snapshots::projected_floor_alert_snapshot_tracks_room_migration(
            &test_config,
        )
        .await;
    }
}

mod curbside_pickup {
    use super::GarnetQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    async fn order_ready_then_vehicle_arrives() {
        let test_config = GarnetQueryConfig::new().await;
        curbside_pickup::order_ready_then_vehicle_arrives(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker: Redis container"]
    async fn vehicle_arrives_then_order_ready() {
        let test_config = GarnetQueryConfig::new().await;
        curbside_pickup::vehicle_arrives_then_order_ready(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker: Redis container"]
    async fn vehicle_arrives_then_order_ready_duplicate() {
        let test_config = GarnetQueryConfig::new().await;
        curbside_pickup::vehicle_arrives_then_order_ready_duplicate(&test_config).await;
    }

    #[tokio::test]
    async fn join_property_removed_removes_joined_row() {
        let test_config = GarnetQueryConfig::new().await;
        curbside_pickup::join_property_removed_removes_joined_row(&test_config).await;
    }
}

mod incident_alert {
    use super::GarnetQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    pub async fn incident_alert() {
        let test_config = GarnetQueryConfig::new().await;
        incident_alert::incident_alert(&test_config).await;
    }
}

mod min_value {
    use super::GarnetQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    pub async fn min_value() {
        let test_config = GarnetQueryConfig::new().await;
        min_value::min_value(&test_config).await;
    }

    #[tokio::test]
    pub async fn min_and_max_of_negative_fractions() {
        let test_config = GarnetQueryConfig::new().await;
        min_value::min_and_max_of_negative_fractions(&test_config).await;
    }
}

mod overdue_invoice {
    use super::GarnetQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    pub async fn overdue_invoice() {
        let test_config = GarnetQueryConfig::new().await;
        overdue_invoice::overdue_invoice(&test_config).await;
    }

    #[tokio::test]
    pub async fn overdue_count_persistent() {
        let test_config = GarnetQueryConfig::new().await;
        overdue_invoice::overdue_count_persistent(&test_config).await;
    }
}

mod sensor_heartbeat {
    use super::GarnetQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    pub async fn not_reported() {
        let test_config = GarnetQueryConfig::new().await;
        sensor_heartbeat::not_reported(&test_config).await;
    }

    #[tokio::test]
    pub async fn percent_not_reported() {
        let test_config = GarnetQueryConfig::new().await;
        sensor_heartbeat::percent_not_reported(&test_config).await;
    }
}

mod temporal_retrieval {
    use super::GarnetQueryConfig;
    use shared_tests::temporal_retrieval::get_version_by_timestamp;
    use shared_tests::temporal_retrieval::get_versions_by_timerange;

    #[tokio::test]
    async fn get_version_by_timestamp() {
        let test_config = GarnetQueryConfig::new().await;
        get_version_by_timestamp::get_version_by_timestamp(&test_config).await;
    }

    #[tokio::test]
    async fn get_versions_by_range() {
        let test_config = GarnetQueryConfig::new().await;
        get_versions_by_timerange::get_versions_by_timerange(&test_config).await;
    }

    #[tokio::test]
    async fn get_versions_by_range_with_initial_value() {
        let test_config = GarnetQueryConfig::new().await;
        get_versions_by_timerange::get_versions_by_timerange_with_initial_value_flag(&test_config)
            .await;
    }
}

mod greater_than_a_threshold {
    use super::GarnetQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    pub async fn greater_than_a_threshold() {
        let test_config = GarnetQueryConfig::new().await;
        greater_than_a_threshold::greater_than_a_threshold(&test_config).await;
    }

    #[tokio::test]
    pub async fn greater_than_a_threshold_by_customer() {
        let test_config = GarnetQueryConfig::new().await;
        greater_than_a_threshold::greater_than_a_threshold_by_customer(&test_config).await;
    }
}

mod steps_happen_in_any_order {
    use super::GarnetQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    pub async fn steps_happen_in_any_order() {
        let test_config = GarnetQueryConfig::new().await;
        steps_happen_in_any_order::steps_happen_in_any_order(&test_config).await;
    }
}

mod linear_regression {
    use super::GarnetQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    async fn linear_gradient() {
        let test_config = GarnetQueryConfig::new().await;
        linear_regression::linear_gradient(&test_config).await;
    }
}

mod index {
    use super::GarnetQueryConfig;
    use drasi_core::interface::FutureQueue;

    #[tokio::test]
    async fn future_queue_push_always() {
        let test_config = GarnetQueryConfig::new().await;
        let (fqi, sc) = test_config
            .build_future_queue(&drasi_core::ComponentId::generate())
            .await;
        fqi.clear().await.unwrap();
        shared_tests::index::future_queue::push_always(&fqi, &sc).await;
    }

    #[tokio::test]
    async fn future_queue_push_not_exists() {
        let test_config = GarnetQueryConfig::new().await;
        let (fqi, sc) = test_config
            .build_future_queue(&drasi_core::ComponentId::generate())
            .await;
        fqi.clear().await.unwrap();
        shared_tests::index::future_queue::push_not_exists(&fqi, &sc).await;
    }

    #[tokio::test]
    async fn future_queue_clear_removes_all() {
        let test_config = GarnetQueryConfig::new().await;
        let (fqi, sc) = test_config
            .build_future_queue(&drasi_core::ComponentId::generate())
            .await;
        shared_tests::index::future_queue::clear_removes_all(&fqi, &sc).await;
    }

    #[tokio::test]
    async fn future_queue_push_overwrite() {
        let test_config = GarnetQueryConfig::new().await;
        let (fqi, sc) = test_config
            .build_future_queue(&drasi_core::ComponentId::generate())
            .await;
        fqi.clear().await.unwrap();
        shared_tests::index::future_queue::push_overwrite(&fqi, &sc).await;
    }

    #[tokio::test]
    async fn future_queue_same_due_time_entries_are_tracked_separately() {
        let test_config = GarnetQueryConfig::new().await;
        let (fqi, sc) = test_config
            .build_future_queue(&drasi_core::ComponentId::generate())
            .await;
        shared_tests::index::future_queue::same_due_time_entries_are_tracked_separately(&fqi, &sc)
            .await;
    }

    #[tokio::test]
    async fn element_index_a_step_moves_a_node_between_joins() {
        let test_config = GarnetQueryConfig::new().await;
        let (elements, sc) = test_config
            .build_element_index(&drasi_core::ComponentId::generate())
            .await;
        shared_tests::index::element_index::a_step_moves_a_node_between_joins(&elements, &sc).await;
    }

    #[tokio::test]
    async fn future_queue_a_step_sees_what_it_pushed() {
        let test_config = GarnetQueryConfig::new().await;
        let (fqi, sc) = test_config
            .build_future_queue(&drasi_core::ComponentId::generate())
            .await;
        shared_tests::index::future_queue::a_step_sees_what_it_pushed(&fqi, &sc).await;
    }

    #[tokio::test]
    async fn future_queue_a_step_pops_only_what_is_due() {
        let test_config = GarnetQueryConfig::new().await;
        let (fqi, sc) = test_config
            .build_future_queue(&drasi_core::ComponentId::generate())
            .await;
        shared_tests::index::future_queue::a_step_pops_only_what_is_due(&fqi, &sc).await;
    }

    #[tokio::test]
    async fn future_queue_a_step_pushes_again_what_it_popped() {
        let test_config = GarnetQueryConfig::new().await;
        let (fqi, sc) = test_config
            .build_future_queue(&drasi_core::ComponentId::generate())
            .await;
        shared_tests::index::future_queue::a_step_pushes_again_what_it_popped(&fqi, &sc).await;
    }

    #[tokio::test]
    async fn future_queue_an_undone_step_leaves_the_queue_as_it_was() {
        let test_config = GarnetQueryConfig::new().await;
        let (fqi, sc) = test_config
            .build_future_queue(&drasi_core::ComponentId::generate())
            .await;
        shared_tests::index::future_queue::an_undone_step_leaves_the_queue_as_it_was(&fqi, &sc)
            .await;
    }

    #[tokio::test]
    async fn element_index_a_step_clears_the_elements() {
        let test_config = GarnetQueryConfig::new().await;
        let (subject, sc) = test_config
            .build_element_index(&drasi_core::ComponentId::generate())
            .await;
        shared_tests::index::element_index::a_step_clears_the_elements(&subject, &sc).await;
    }

    #[tokio::test]
    async fn archive_index_an_archive_keeps_the_elements_apart() {
        let test_config = GarnetQueryConfig::new().await;
        let (subject, sc) = test_config
            .build_element_index(&drasi_core::ComponentId::generate())
            .await;
        shared_tests::index::element_index::an_archive_keeps_the_elements_apart(&subject, &sc)
            .await;
    }

    #[tokio::test]
    async fn archive_index_a_step_clears_the_archive() {
        let test_config = GarnetQueryConfig::new().await;
        let (subject, sc) = test_config
            .build_element_index(&drasi_core::ComponentId::generate())
            .await;
        shared_tests::index::element_index::a_step_clears_the_archive(&subject, &sc).await;
    }

    #[tokio::test]
    async fn element_index_ids_that_join_to_one_text_name_two_elements() {
        let test_config = GarnetQueryConfig::new().await;
        let query_id = drasi_core::ComponentId::generate();
        let (subject, sc) = test_config.build_element_index(&query_id).await;
        shared_tests::index::element_index::ids_that_join_to_one_text_name_two_elements(
            &subject, &sc,
        )
        .await;
    }

    #[tokio::test]
    async fn element_index_names_that_join_to_one_text_are_two_join_keys() {
        let test_config = GarnetQueryConfig::new().await;
        let query_id = drasi_core::ComponentId::generate();
        let (subject, sc) = test_config.build_element_index(&query_id).await;
        shared_tests::index::element_index::names_that_join_to_one_text_are_two_join_keys(
            &subject, &sc,
        )
        .await;
    }

    #[tokio::test]
    async fn element_index_a_join_compares_whole_values() {
        let test_config = GarnetQueryConfig::new().await;
        let query_id = drasi_core::ComponentId::generate();
        let (subject, sc) = test_config.build_element_index(&query_id).await;
        shared_tests::index::element_index::a_join_compares_whole_values(&subject, &sc).await;
    }

    #[tokio::test]
    async fn archive_index_ids_that_join_to_one_text_have_their_own_versions() {
        let test_config = GarnetQueryConfig::new().await;
        let query_id = drasi_core::ComponentId::generate();
        let (subject, sc) = test_config.build_element_index(&query_id).await;
        shared_tests::index::element_index::ids_that_join_to_one_text_have_their_own_versions(
            &subject, &sc,
        )
        .await;
    }

    #[tokio::test]
    async fn archive_index_an_archive_has_one_version_for_each_time() {
        let test_config = GarnetQueryConfig::new().await;
        let query_id = drasi_core::ComponentId::generate();
        let (subject, sc) = test_config.build_element_index(&query_id).await;
        shared_tests::index::element_index::an_archive_has_one_version_for_each_time(&subject, &sc)
            .await;
    }

    #[tokio::test]
    async fn result_index_keys_that_join_to_one_text_have_their_own_values() {
        let test_config = GarnetQueryConfig::new().await;
        let query_id = drasi_core::ComponentId::generate();
        let (subject, sc) = test_config.build_result_index(&query_id).await;
        shared_tests::index::result_index::keys_that_join_to_one_text_have_their_own_values(
            &subject, &sc,
        )
        .await;
    }

    #[tokio::test]
    async fn result_index_a_set_has_its_numbers_in_order() {
        let test_config = GarnetQueryConfig::new().await;
        let query_id = drasi_core::ComponentId::generate();
        let (subject, sc) = test_config.build_result_index(&query_id).await;
        shared_tests::index::result_index::a_set_has_its_numbers_in_order(&subject, &sc).await;
    }

    #[tokio::test]
    async fn future_queue_parts_that_join_to_one_text_make_two_entries() {
        let test_config = GarnetQueryConfig::new().await;
        let query_id = drasi_core::ComponentId::generate();
        let (subject, sc) = test_config.build_future_queue(&query_id).await;
        shared_tests::index::future_queue::parts_that_join_to_one_text_make_two_entries(
            &subject, &sc,
        )
        .await;
    }

    #[tokio::test]
    async fn result_index_a_step_clears_the_results() {
        let test_config = GarnetQueryConfig::new().await;
        let (subject, sc) = test_config
            .build_result_index(&drasi_core::ComponentId::generate())
            .await;
        shared_tests::index::result_index::a_step_clears_the_results(&subject, &sc).await;
    }

    #[tokio::test]
    async fn future_queue_a_step_clears_the_queue() {
        let test_config = GarnetQueryConfig::new().await;
        let (subject, sc) = test_config
            .build_future_queue(&drasi_core::ComponentId::generate())
            .await;
        shared_tests::index::future_queue::a_step_clears_the_queue(&subject, &sc).await;
    }

    #[tokio::test]
    async fn future_queue_an_undone_push_is_forgotten() {
        let test_config = GarnetQueryConfig::new().await;
        let (subject, sc) = test_config
            .build_future_queue(&drasi_core::ComponentId::generate())
            .await;
        shared_tests::index::future_queue::an_undone_push_is_forgotten(&subject, &sc).await;
    }
}

mod before {
    use super::GarnetQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    async fn before_value() {
        let test_config = GarnetQueryConfig::new().await;
        before::before_value(&test_config).await;
    }

    #[tokio::test]
    async fn before_value_types() {
        let test_config = GarnetQueryConfig::new().await;
        before::value_types(&test_config).await;
    }

    #[tokio::test]
    async fn before_sum() {
        let test_config = GarnetQueryConfig::new().await;
        before::before_sum(&test_config).await;
    }
}

mod prev_unique {
    use super::GarnetQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    async fn prev_unique() {
        let test_config = GarnetQueryConfig::new().await;
        prev_distinct::prev_unique(&test_config).await;
    }
}

mod collect_aggregation {
    use super::GarnetQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    async fn collect_based_aggregation_test() {
        let test_config = GarnetQueryConfig::new().await;
        collect_aggregation::collect_based_aggregation_test(&test_config).await;
    }

    #[tokio::test]
    async fn simple_aggregation_test() {
        let test_config = GarnetQueryConfig::new().await;
        collect_aggregation::simple_aggregation_test(&test_config).await;
    }

    #[tokio::test]
    async fn collect_with_filter() {
        let test_config = GarnetQueryConfig::new().await;
        collect_aggregation::collect_with_filter_test(&test_config).await;
    }

    #[tokio::test]
    async fn collect_objects() {
        let test_config = GarnetQueryConfig::new().await;
        collect_aggregation::collect_objects_test(&test_config).await;
    }

    #[tokio::test]
    async fn collect_mixed_types() {
        let test_config = GarnetQueryConfig::new().await;
        collect_aggregation::collect_mixed_types_test(&test_config).await;
    }

    #[tokio::test]
    async fn multiple_collects() {
        let test_config = GarnetQueryConfig::new().await;
        collect_aggregation::multiple_collects_test(&test_config).await;
    }
}

mod session {
    use std::sync::Arc;

    use drasi_core::{
        evaluation::functions::aggregation::ValueAccumulator,
        interface::{
            AccumulatorIndex, CheckpointStore, ElementIndex, FutureQueue, LazySortedSetStore,
            PushType, ResultKey, ResultOwner, SessionControl,
        },
        models::{Element, ElementMetadata, ElementPropertyMap, ElementReference},
    };
    use drasi_state_store_garnet::{
        element_index::GarnetElementIndex, future_queue::GarnetFutureQueue,
        result_index::GarnetResultIndex, GarnetSessionControl, GarnetSessionState,
    };
    use futures::StreamExt;
    use ordered_float::OrderedFloat;

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn session_rollback_discards_writes() {
        let redis = super::shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let query_id = drasi_core::ComponentId::generate();

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = GarnetSessionControl::new(session_state.clone());
        let element_index = GarnetElementIndex::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection.clone(),
            true,
            session_state.clone(),
        );
        let result_index = GarnetResultIndex::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection.clone(),
            session_state.clone(),
        );
        let future_queue = GarnetFutureQueue::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection,
            session_state,
        );

        element_index.clear().await.unwrap();
        result_index.clear().await.unwrap();
        future_queue.clear().await.unwrap();

        let element_ref = ElementReference::new("source1", "node1");
        let node = Element::Node {
            metadata: ElementMetadata {
                reference: element_ref.clone(),
                labels: Arc::new([Arc::from("TestLabel")]),
                effective_from: 1000,
            },
            properties: ElementPropertyMap::new(),
        };
        let result_key = ResultKey::InputHash(1);
        let result_owner = ResultOwner::Function(0);

        // Begin session, write to all three indexes, then rollback
        session_control.begin().await.unwrap();

        element_index.set_element(&node, &vec![]).await.unwrap();
        result_index
            .set(
                result_key.clone(),
                result_owner.clone(),
                Some(ValueAccumulator::Count { value: 42 }),
            )
            .await
            .unwrap();
        future_queue
            .push(PushType::Always, 1, 1, &element_ref, 10, 20)
            .await
            .unwrap();

        session_control.rollback().unwrap();

        // Verify nothing persisted — reads require a session
        session_control.begin().await.unwrap();

        let elem = element_index.get_element(&element_ref).await.unwrap();
        assert!(elem.is_none(), "element should not persist after rollback");

        let acc = result_index.get(&result_key, &result_owner).await.unwrap();
        assert!(
            acc.is_none(),
            "accumulator should not persist after rollback"
        );

        session_control.rollback().unwrap();

        // With no session open, a read sees what the last commit left.
        let due = future_queue.peek_due_time().await.unwrap();
        assert!(due.is_none(), "future queue should be empty after rollback");
    }

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn session_commit_persists_writes() {
        let redis = super::shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let query_id = drasi_core::ComponentId::generate();

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = GarnetSessionControl::new(session_state.clone());
        let element_index = GarnetElementIndex::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection.clone(),
            true,
            session_state.clone(),
        );
        let result_index = GarnetResultIndex::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection.clone(),
            session_state.clone(),
        );
        let future_queue = GarnetFutureQueue::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection,
            session_state,
        );

        element_index.clear().await.unwrap();
        result_index.clear().await.unwrap();
        future_queue.clear().await.unwrap();

        let element_ref = ElementReference::new("source1", "node1");
        let node = Element::Node {
            metadata: ElementMetadata {
                reference: element_ref.clone(),
                labels: Arc::new([Arc::from("TestLabel")]),
                effective_from: 1000,
            },
            properties: ElementPropertyMap::new(),
        };
        let result_key = ResultKey::InputHash(1);
        let result_owner = ResultOwner::Function(0);

        // Begin session, write to all three indexes, then commit
        session_control.begin().await.unwrap();

        element_index.set_element(&node, &vec![]).await.unwrap();
        result_index
            .set(
                result_key.clone(),
                result_owner.clone(),
                Some(ValueAccumulator::Count { value: 42 }),
            )
            .await
            .unwrap();
        future_queue
            .push(PushType::Always, 1, 1, &element_ref, 10, 20)
            .await
            .unwrap();

        session_control.commit().await.unwrap();

        // Verify data persisted — reads require a session
        session_control.begin().await.unwrap();

        let elem = element_index.get_element(&element_ref).await.unwrap();
        assert!(elem.is_some(), "element should persist after commit");

        let acc = result_index.get(&result_key, &result_owner).await.unwrap();
        assert!(acc.is_some(), "accumulator should persist after commit");
        match acc.unwrap() {
            ValueAccumulator::Count { value } => assert_eq!(value, 42),
            other => panic!("expected Count, got {other:?}"),
        }

        session_control.rollback().unwrap();

        // With no session open, a read sees what the last commit left.
        let due = future_queue.peek_due_time().await.unwrap();
        assert_eq!(due, Some(20));
    }

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn session_read_your_writes() {
        let redis = super::shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let query_id = drasi_core::ComponentId::generate();

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = GarnetSessionControl::new(session_state.clone());
        let element_index = GarnetElementIndex::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection.clone(),
            true,
            session_state.clone(),
        );
        let result_index = GarnetResultIndex::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection.clone(),
            session_state.clone(),
        );

        element_index.clear().await.unwrap();
        result_index.clear().await.unwrap();

        let element_ref = ElementReference::new("source1", "node1");
        let node = Element::Node {
            metadata: ElementMetadata {
                reference: element_ref.clone(),
                labels: Arc::new([Arc::from("TestLabel")]),
                effective_from: 1000,
            },
            properties: ElementPropertyMap::new(),
        };
        let result_key = ResultKey::InputHash(1);
        let result_owner = ResultOwner::Function(0);

        session_control.begin().await.unwrap();

        element_index.set_element(&node, &vec![]).await.unwrap();
        result_index
            .set(
                result_key.clone(),
                result_owner.clone(),
                Some(ValueAccumulator::Count { value: 42 }),
            )
            .await
            .unwrap();

        // Read within the same session — buffer should serve these
        let elem = element_index.get_element(&element_ref).await.unwrap();
        assert!(elem.is_some(), "element should be visible within session");

        let acc = result_index.get(&result_key, &result_owner).await.unwrap();
        assert!(
            acc.is_some(),
            "accumulator should be visible within session"
        );
        match acc.unwrap() {
            ValueAccumulator::Count { value } => assert_eq!(value, 42),
            other => panic!("expected Count, got {other:?}"),
        }

        session_control.commit().await.unwrap();

        // Verify still readable after commit — reads require a session
        session_control.begin().await.unwrap();

        let elem = element_index.get_element(&element_ref).await.unwrap();
        assert!(elem.is_some(), "element should persist after commit");

        let acc = result_index.get(&result_key, &result_owner).await.unwrap();
        assert!(acc.is_some(), "accumulator should persist after commit");

        session_control.rollback().unwrap();
    }

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn session_rollback_then_retry() {
        let redis = super::shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let query_id = drasi_core::ComponentId::generate();

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = GarnetSessionControl::new(session_state.clone());
        let element_index = GarnetElementIndex::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection.clone(),
            true,
            session_state.clone(),
        );
        let result_index = GarnetResultIndex::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection.clone(),
            session_state.clone(),
        );

        element_index.clear().await.unwrap();
        result_index.clear().await.unwrap();

        let element_ref = ElementReference::new("source1", "node1");
        let result_key = ResultKey::InputHash(1);
        let result_owner = ResultOwner::Function(0);

        // First session: write v1, then rollback
        let node_v1 = Element::Node {
            metadata: ElementMetadata {
                reference: element_ref.clone(),
                labels: Arc::new([Arc::from("TestLabel")]),
                effective_from: 1000,
            },
            properties: ElementPropertyMap::new(),
        };

        session_control.begin().await.unwrap();
        element_index.set_element(&node_v1, &vec![]).await.unwrap();
        result_index
            .set(
                result_key.clone(),
                result_owner.clone(),
                Some(ValueAccumulator::Count { value: 99 }),
            )
            .await
            .unwrap();
        session_control.rollback().unwrap();

        // Second session: write v2, then commit
        let node_v2 = Element::Node {
            metadata: ElementMetadata {
                reference: element_ref.clone(),
                labels: Arc::new([Arc::from("TestLabel")]),
                effective_from: 2000,
            },
            properties: ElementPropertyMap::new(),
        };

        session_control.begin().await.unwrap();
        element_index.set_element(&node_v2, &vec![]).await.unwrap();
        result_index
            .set(
                result_key.clone(),
                result_owner.clone(),
                Some(ValueAccumulator::Count { value: 77 }),
            )
            .await
            .unwrap();
        session_control.commit().await.unwrap();

        // Verify v2 persisted (not v1) — reads require a session
        session_control.begin().await.unwrap();

        let elem = element_index.get_element(&element_ref).await.unwrap();
        assert!(elem.is_some(), "element should persist after commit");
        match elem.unwrap().as_ref() {
            Element::Node { metadata, .. } => {
                assert_eq!(metadata.effective_from, 2000, "should be v2, not v1");
            }
            _ => panic!("expected Node"),
        }

        let acc = result_index.get(&result_key, &result_owner).await.unwrap();
        assert!(acc.is_some(), "accumulator should persist after commit");
        match acc.unwrap() {
            ValueAccumulator::Count { value } => {
                assert_eq!(value, 77, "should be second session's value");
            }
            other => panic!("expected Count, got {other:?}"),
        }

        session_control.rollback().unwrap();
    }

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn session_increment_stacking() {
        let redis = super::shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let query_id = drasi_core::ComponentId::generate();

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = GarnetSessionControl::new(session_state.clone());
        let result_index = GarnetResultIndex::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection.clone(),
            session_state.clone(),
        );

        result_index.clear().await.unwrap();

        session_control.begin().await.unwrap();

        // Two increments to the same key within one session
        result_index
            .increment_value_count(1, OrderedFloat(5.0), 1)
            .await
            .unwrap();
        result_index
            .increment_value_count(1, OrderedFloat(5.0), 1)
            .await
            .unwrap();

        // Within session: buffer should show accumulated count of 2
        let count = result_index
            .get_value_count(1, OrderedFloat(5.0))
            .await
            .unwrap();
        assert_eq!(
            count, 2,
            "buffer should show accumulated count within session"
        );

        session_control.commit().await.unwrap();

        // After commit: Redis should show 2 — reads require a session
        session_control.begin().await.unwrap();

        let count = result_index
            .get_value_count(1, OrderedFloat(5.0))
            .await
            .unwrap();
        assert_eq!(count, 2, "committed count should be 2");

        session_control.rollback().unwrap();
    }

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn session_delete_then_reinsert() {
        let redis = super::shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let query_id = drasi_core::ComponentId::generate();

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = GarnetSessionControl::new(session_state.clone());
        let element_index = GarnetElementIndex::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection.clone(),
            true,
            session_state.clone(),
        );

        element_index.clear().await.unwrap();

        let element_ref = ElementReference::new("source1", "node1");

        // Write v1 within a session
        let node_v1 = Element::Node {
            metadata: ElementMetadata {
                reference: element_ref.clone(),
                labels: Arc::new([Arc::from("TestLabel")]),
                effective_from: 1000,
            },
            properties: ElementPropertyMap::new(),
        };
        session_control.begin().await.unwrap();
        element_index.set_element(&node_v1, &vec![]).await.unwrap();
        session_control.commit().await.unwrap();

        // Within a session: delete then reinsert with different effective_from
        let node_v2 = Element::Node {
            metadata: ElementMetadata {
                reference: element_ref.clone(),
                labels: Arc::new([Arc::from("TestLabel")]),
                effective_from: 2000,
            },
            properties: ElementPropertyMap::new(),
        };

        session_control.begin().await.unwrap();
        element_index.delete_element(&element_ref).await.unwrap();
        element_index.set_element(&node_v2, &vec![]).await.unwrap();
        session_control.commit().await.unwrap();

        // Verify v2 persisted — reads require a session
        session_control.begin().await.unwrap();

        let elem = element_index.get_element(&element_ref).await.unwrap();
        assert!(elem.is_some(), "element should exist after delete+reinsert");
        match elem.unwrap().as_ref() {
            Element::Node { metadata, .. } => {
                assert_eq!(
                    metadata.effective_from, 2000,
                    "should be v2 after delete+reinsert"
                );
            }
            _ => panic!("expected Node"),
        }

        session_control.rollback().unwrap();
    }

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn session_get_value_count_missing_key() {
        let redis = super::shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let query_id = drasi_core::ComponentId::generate();

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = GarnetSessionControl::new(session_state.clone());
        let result_index = GarnetResultIndex::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection,
            session_state.clone(),
        );

        result_index.clear().await.unwrap();

        session_control.begin().await.unwrap();

        // Query a value count for a key that has never been written
        let count = result_index
            .get_value_count(42, OrderedFloat(99.0))
            .await
            .unwrap();
        assert_eq!(count, 0, "missing key should return 0, not error");

        session_control.rollback().unwrap();
    }

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn session_get_next_with_in_session_increments() {
        let redis = super::shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let query_id = drasi_core::ComponentId::generate();

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = GarnetSessionControl::new(session_state.clone());
        let result_index = GarnetResultIndex::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection,
            session_state.clone(),
        );

        result_index.clear().await.unwrap();

        session_control.begin().await.unwrap();

        // Increment two different values in the same sorted set
        result_index
            .increment_value_count(1, OrderedFloat(10.0), 1)
            .await
            .unwrap();
        result_index
            .increment_value_count(1, OrderedFloat(20.0), 1)
            .await
            .unwrap();

        // get_next(None) should return the smallest value
        let next = result_index.get_next(1, None).await.unwrap();
        assert_eq!(
            next,
            Some((OrderedFloat(10.0), 1)),
            "first value should be 10.0 with count 1"
        );

        // get_next(Some(10.0)) should return the next value
        let next = result_index
            .get_next(1, Some(OrderedFloat(10.0)))
            .await
            .unwrap();
        assert_eq!(
            next,
            Some((OrderedFloat(20.0), 1)),
            "next after 10.0 should be 20.0 with count 1"
        );

        // get_next(Some(20.0)) should return None
        let next = result_index
            .get_next(1, Some(OrderedFloat(20.0)))
            .await
            .unwrap();
        assert!(next.is_none(), "nothing after 20.0");

        session_control.rollback().unwrap();
    }

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn session_future_queue_consecutive_pops() {
        let redis = super::shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let query_id = drasi_core::ComponentId::generate();

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = GarnetSessionControl::new(session_state.clone());
        let future_queue = GarnetFutureQueue::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection,
            session_state,
        );

        future_queue.clear().await.unwrap();

        session_control.begin().await.unwrap();

        let ref_a = ElementReference::new("src", "a");
        let ref_b = ElementReference::new("src", "b");
        let ref_c = ElementReference::new("src", "c");

        // Push 3 items with out-of-order due_times
        future_queue
            .push(PushType::Always, 1, 1, &ref_a, 100, 30)
            .await
            .unwrap();
        future_queue
            .push(PushType::Always, 2, 2, &ref_b, 100, 10)
            .await
            .unwrap();
        future_queue
            .push(PushType::Always, 3, 3, &ref_c, 100, 20)
            .await
            .unwrap();

        // Pop should return in due_time order: 10, 20, 30
        let first = future_queue.pop().await.unwrap().unwrap();
        assert_eq!(first.due_time, 10, "first pop should be due_time 10");

        let second = future_queue.pop().await.unwrap().unwrap();
        assert_eq!(second.due_time, 20, "second pop should be due_time 20");

        let third = future_queue.pop().await.unwrap().unwrap();
        assert_eq!(third.due_time, 30, "third pop should be due_time 30");

        let empty = future_queue.pop().await.unwrap();
        assert!(empty.is_none(), "queue should be empty after 3 pops");

        session_control.rollback().unwrap();
    }

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn session_future_queue_pop_after_rollback() {
        let redis = super::shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let query_id = drasi_core::ComponentId::generate();

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = GarnetSessionControl::new(session_state.clone());
        let future_queue = GarnetFutureQueue::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection,
            session_state,
        );

        future_queue.clear().await.unwrap();

        let element_ref = ElementReference::new("src", "node1");

        // Push in a session, then rollback
        session_control.begin().await.unwrap();
        future_queue
            .push(PushType::Always, 1, 1, &element_ref, 100, 200)
            .await
            .unwrap();
        session_control.rollback().unwrap();

        // With no session open, a read sees what the last commit left.
        let due = future_queue.peek_due_time().await.unwrap();
        assert!(due.is_none(), "nothing should persist after rollback");

        // pop within a new session should also return None
        session_control.begin().await.unwrap();
        let popped = future_queue.pop().await.unwrap();
        assert!(popped.is_none(), "pop should return None after rollback");
        session_control.rollback().unwrap();
    }

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn session_future_queue_remove_within_session() {
        let redis = super::shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let query_id = drasi_core::ComponentId::generate();

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = GarnetSessionControl::new(session_state.clone());
        let future_queue = GarnetFutureQueue::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection,
            session_state,
        );

        future_queue.clear().await.unwrap();

        session_control.begin().await.unwrap();

        let element_ref = ElementReference::new("src", "node1");

        // Push then remove in the same session
        future_queue
            .push(PushType::Always, 1, 1, &element_ref, 100, 200)
            .await
            .unwrap();
        future_queue.remove(1, 1).await.unwrap();

        // Pop should return None within the same session
        let popped = future_queue.pop().await.unwrap();
        assert!(
            popped.is_none(),
            "pop should return None after remove in same session"
        );

        session_control.commit().await.unwrap();

        // Verify nothing persisted
        session_control.begin().await.unwrap();
        let popped = future_queue.pop().await.unwrap();
        assert!(
            popped.is_none(),
            "pop should return None after commit of remove"
        );
        session_control.rollback().unwrap();
    }

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn session_sequence_counter_rollback_and_commit() {
        let redis = super::shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let query_id = drasi_core::ComponentId::generate();

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = GarnetSessionControl::new(session_state.clone());
        let checkpoint_store = drasi_state_store_garnet::GarnetCheckpointStore::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection,
            session_state.clone(),
        );

        checkpoint_store.clear_checkpoints().await.unwrap();

        // Commit sequence 5
        session_control.begin().await.unwrap();
        checkpoint_store
            .stage_checkpoint(
                &drasi_core::interface::CheckpointKey::Source(
                    drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000033b")
                        .expect("fixture UUID"),
                ),
                5,
                None,
            )
            .await
            .unwrap();
        session_control.commit().await.unwrap();

        // Verify it persisted
        session_control.begin().await.unwrap();
        let cp = checkpoint_store
            .read_checkpoint(&drasi_core::interface::CheckpointKey::Source(
                drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000033b")
                    .expect("fixture UUID"),
            ))
            .await
            .unwrap();
        assert_eq!(cp.as_ref().unwrap().sequence, 5);

        // Stage sequence 10 then rollback
        checkpoint_store
            .stage_checkpoint(
                &drasi_core::interface::CheckpointKey::Source(
                    drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000033c")
                        .expect("fixture UUID"),
                ),
                10,
                None,
            )
            .await
            .unwrap();
        session_control.rollback().unwrap();

        // Verify rollback preserved the old value (change-2 should not exist)
        session_control.begin().await.unwrap();
        let cp = checkpoint_store
            .read_checkpoint(&drasi_core::interface::CheckpointKey::Source(
                drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000033c")
                    .expect("fixture UUID"),
            ))
            .await
            .unwrap();
        assert!(
            cp.is_none(),
            "change-2 checkpoint should not exist after rollback"
        );
        // change-1 still has sequence 5
        let cp = checkpoint_store
            .read_checkpoint(&drasi_core::interface::CheckpointKey::Source(
                drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000033b")
                    .expect("fixture UUID"),
            ))
            .await
            .unwrap();
        assert_eq!(
            cp.as_ref().unwrap().sequence,
            5,
            "sequence should not change after rollback"
        );

        // Now commit sequence 10
        checkpoint_store
            .stage_checkpoint(
                &drasi_core::interface::CheckpointKey::Source(
                    drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000033c")
                        .expect("fixture UUID"),
                ),
                10,
                None,
            )
            .await
            .unwrap();
        session_control.commit().await.unwrap();

        // Verify it persisted
        session_control.begin().await.unwrap();
        let cp = checkpoint_store
            .read_checkpoint(&drasi_core::interface::CheckpointKey::Source(
                drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000033c")
                    .expect("fixture UUID"),
            ))
            .await
            .unwrap();
        assert_eq!(cp.as_ref().unwrap().sequence, 10);
        session_control.rollback().unwrap();
    }

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn session_relationship_edges() {
        let redis = super::shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let query_id = drasi_core::ComponentId::generate();

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = GarnetSessionControl::new(session_state.clone());
        let element_index = GarnetElementIndex::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection,
            true,
            session_state.clone(),
        );

        element_index.clear().await.unwrap();

        let node_a_ref = ElementReference::new("src", "node_a");
        let node_b_ref = ElementReference::new("src", "node_b");
        let rel_ref = ElementReference::new("src", "rel1");

        let node_a = Element::Node {
            metadata: ElementMetadata {
                reference: node_a_ref.clone(),
                labels: Arc::new([Arc::from("Person")]),
                effective_from: 1000,
            },
            properties: ElementPropertyMap::new(),
        };
        let node_b = Element::Node {
            metadata: ElementMetadata {
                reference: node_b_ref.clone(),
                labels: Arc::new([Arc::from("Person")]),
                effective_from: 1000,
            },
            properties: ElementPropertyMap::new(),
        };
        // in_node = source, out_node = target
        let relation = Element::Relation {
            metadata: ElementMetadata {
                reference: rel_ref.clone(),
                labels: Arc::new([Arc::from("KNOWS")]),
                effective_from: 1000,
            },
            in_node: node_a_ref.clone(),
            out_node: node_b_ref.clone(),
            properties: ElementPropertyMap::new(),
        };

        session_control.begin().await.unwrap();

        element_index.set_element(&node_a, &vec![0]).await.unwrap();
        element_index.set_element(&node_b, &vec![0]).await.unwrap();
        element_index
            .set_element(&relation, &vec![0])
            .await
            .unwrap();

        // Verify inbound edges: node_a is the in_node (source), so querying
        // by inbound for node_a should return the relation
        let inbound_stream = element_index
            .get_slot_elements_by_inbound(0, &node_a_ref)
            .await
            .unwrap();
        let inbound: Vec<_> = inbound_stream.collect().await;
        assert_eq!(inbound.len(), 1, "should have 1 inbound relation");

        // Verify outbound edges: node_b is the out_node (target), so querying
        // by outbound for node_b should return the relation
        let outbound_stream = element_index
            .get_slot_elements_by_outbound(0, &node_b_ref)
            .await
            .unwrap();
        let outbound: Vec<_> = outbound_stream.collect().await;
        assert_eq!(outbound.len(), 1, "should have 1 outbound relation");

        // Rollback — edges should disappear
        session_control.rollback().unwrap();

        session_control.begin().await.unwrap();

        let inbound_stream = element_index
            .get_slot_elements_by_inbound(0, &node_a_ref)
            .await
            .unwrap();
        let inbound: Vec<_> = inbound_stream.collect().await;
        assert!(inbound.is_empty(), "inbound should be empty after rollback");

        let outbound_stream = element_index
            .get_slot_elements_by_outbound(0, &node_b_ref)
            .await
            .unwrap();
        let outbound: Vec<_> = outbound_stream.collect().await;
        assert!(
            outbound.is_empty(),
            "outbound should be empty after rollback"
        );

        session_control.rollback().unwrap();
    }

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn session_archive_get_element_as_at() {
        use drasi_core::interface::ElementArchiveIndex;

        let redis = super::shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let query_id = drasi_core::ComponentId::generate();

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = GarnetSessionControl::new(session_state.clone());
        let element_index = GarnetElementIndex::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection,
            true,
            session_state.clone(),
        );

        ElementIndex::clear(&element_index).await.unwrap();

        let element_ref = ElementReference::new("src", "node1");

        // Commit v1 with effective_from: 1000
        let node_v1 = Element::Node {
            metadata: ElementMetadata {
                reference: element_ref.clone(),
                labels: Arc::new([Arc::from("TestLabel")]),
                effective_from: 1000,
            },
            properties: ElementPropertyMap::new(),
        };
        session_control.begin().await.unwrap();
        element_index.set_element(&node_v1, &vec![]).await.unwrap();
        session_control.commit().await.unwrap();

        // Commit v2 with effective_from: 2000
        let node_v2 = Element::Node {
            metadata: ElementMetadata {
                reference: element_ref.clone(),
                labels: Arc::new([Arc::from("TestLabel")]),
                effective_from: 2000,
            },
            properties: ElementPropertyMap::new(),
        };
        session_control.begin().await.unwrap();
        element_index.set_element(&node_v2, &vec![]).await.unwrap();
        session_control.commit().await.unwrap();

        // Query at different timestamps
        session_control.begin().await.unwrap();

        // At t=500: before any version exists
        let result = element_index
            .get_element_as_at(&element_ref, 500)
            .await
            .unwrap();
        assert!(result.is_none(), "no version at t=500");

        // At t=1500: should get v1 (effective_from: 1000)
        let result = element_index
            .get_element_as_at(&element_ref, 1500)
            .await
            .unwrap();
        assert!(result.is_some(), "should find v1 at t=1500");
        match result.unwrap().as_ref() {
            Element::Node { metadata, .. } => {
                assert_eq!(metadata.effective_from, 1000, "should be v1");
            }
            _ => panic!("expected Node"),
        }

        // At t=2500: should get v2 (effective_from: 2000)
        let result = element_index
            .get_element_as_at(&element_ref, 2500)
            .await
            .unwrap();
        assert!(result.is_some(), "should find v2 at t=2500");
        match result.unwrap().as_ref() {
            Element::Node { metadata, .. } => {
                assert_eq!(metadata.effective_from, 2000, "should be v2");
            }
            _ => panic!("expected Node"),
        }

        session_control.rollback().unwrap();
    }

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn session_double_begin_nests() {
        let redis = super::shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();

        let session_state = Arc::new(GarnetSessionState::new(connection));
        let session_control = GarnetSessionControl::new(session_state);

        session_control.begin().await.unwrap();

        // Second begin nests — returns Ok, depth is now 2
        session_control
            .begin()
            .await
            .expect("nested begin should succeed");

        // Rollback at any depth aborts the entire session
        session_control.rollback().unwrap();
    }

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn session_commit_without_begin_errors() {
        let redis = super::shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();

        let session_state = Arc::new(GarnetSessionState::new(connection));
        let session_control = GarnetSessionControl::new(session_state);

        // Commit without begin should error
        let result = session_control.commit().await;
        assert!(result.is_err(), "commit without begin should return error");
    }

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn session_result_index_delete_then_reinsert() {
        let redis = super::shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let query_id = drasi_core::ComponentId::generate();

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = GarnetSessionControl::new(session_state.clone());
        let result_index = GarnetResultIndex::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection,
            session_state.clone(),
        );

        result_index.clear().await.unwrap();

        let result_key = ResultKey::InputHash(1);
        let result_owner = ResultOwner::Function(0);

        session_control.begin().await.unwrap();

        // Set, delete, then re-set within the same session
        result_index
            .set(
                result_key.clone(),
                result_owner.clone(),
                Some(ValueAccumulator::Count { value: 42 }),
            )
            .await
            .unwrap();
        result_index
            .set(result_key.clone(), result_owner.clone(), None)
            .await
            .unwrap();
        result_index
            .set(
                result_key.clone(),
                result_owner.clone(),
                Some(ValueAccumulator::Count { value: 77 }),
            )
            .await
            .unwrap();

        // Read within session should see the final value
        let acc = result_index.get(&result_key, &result_owner).await.unwrap();
        assert!(acc.is_some(), "should see reinserted value in session");
        match acc.unwrap() {
            ValueAccumulator::Count { value } => assert_eq!(value, 77),
            other => panic!("expected Count(77), got {other:?}"),
        }

        session_control.commit().await.unwrap();

        // Verify persisted value after commit
        session_control.begin().await.unwrap();
        let acc = result_index.get(&result_key, &result_owner).await.unwrap();
        assert!(acc.is_some(), "should persist after commit");
        match acc.unwrap() {
            ValueAccumulator::Count { value } => assert_eq!(value, 77),
            other => panic!("expected Count(77), got {other:?}"),
        }
        session_control.rollback().unwrap();
    }
}

mod source_update_upsert {
    use super::GarnetQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    async fn test_upsert_semantics() {
        let test_config = GarnetQueryConfig::new().await;
        source_update_upsert::test_upsert_semantics(&test_config).await;
    }

    #[tokio::test]
    async fn test_partial_updates() {
        let test_config = GarnetQueryConfig::new().await;
        source_update_upsert::test_partial_updates(&test_config).await;
    }

    #[tokio::test]
    async fn test_stateless_processing() {
        let test_config = GarnetQueryConfig::new().await;
        source_update_upsert::test_stateless_processing(&test_config).await;
    }

    #[tokio::test]
    async fn test_query_matching() {
        let test_config = GarnetQueryConfig::new().await;
        source_update_upsert::test_query_matching(&test_config).await;
    }

    #[tokio::test]
    async fn test_multiple_entities() {
        let test_config = GarnetQueryConfig::new().await;
        source_update_upsert::test_multiple_entities(&test_config).await;
    }

    #[tokio::test]
    async fn test_relationship_upsert() {
        let test_config = GarnetQueryConfig::new().await;
        source_update_upsert::test_relationship_upsert(&test_config).await;
    }

    #[tokio::test]
    async fn test_aggregation_with_upserts() {
        let test_config = GarnetQueryConfig::new().await;
        source_update_upsert::test_aggregation_with_upserts(&test_config).await;
    }
}

mod checkpoint_tests {
    use super::*;
    use drasi_core::interface::{AccumulatorIndex, SessionControl};
    use drasi_state_store_garnet::checkpoint::GarnetCheckpointStore;

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn sequence_counter() {
        let redis = shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let query_id = drasi_core::ComponentId::generate();

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = GarnetSessionControl::new(session_state.clone());
        let subject = GarnetCheckpointStore::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection,
            session_state,
        );

        session_control.begin().await.unwrap();
        shared_tests::sequence_counter::sequence_counter(&subject).await;
        session_control.commit().await.unwrap();
    }

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn checkpoint_round_trip() {
        let redis = shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let query_id = drasi_core::ComponentId::generate();

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = GarnetSessionControl::new(session_state.clone());
        let subject = GarnetCheckpointStore::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection,
            session_state,
        );

        session_control.begin().await.unwrap();
        shared_tests::sequence_counter::checkpoint_round_trip(&subject).await;
        session_control.commit().await.unwrap();
    }

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    async fn result_sequence_counter() {
        let redis = shared_redis().await;
        let client = redis::Client::open(redis.url()).unwrap();
        let connection = client.get_multiplexed_async_connection().await.unwrap();
        let query_id = drasi_core::ComponentId::generate();

        let session_state = Arc::new(GarnetSessionState::new(connection.clone()));
        let session_control = GarnetSessionControl::new(session_state.clone());
        let subject = GarnetResultIndex::new(
            &drasi_core::interface::StorageScope::default(),
            &query_id,
            connection,
            session_state,
        );

        subject.clear().await.unwrap();
        session_control.begin().await.unwrap();
        shared_tests::sequence_counter::result_sequence_counter(&subject).await;
        session_control.commit().await.unwrap();
    }
}
