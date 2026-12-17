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

use std::{env, sync::Arc};

use async_trait::async_trait;

use drasi_core::{
    interface::{AccumulatorIndex, ElementIndex, FutureQueue},
    query::QueryBuilder,
};
use shared_tests::QueryTestConfig;
use uuid::Uuid;

use drasi_state_store_rocksdb::{
    element_index::RocksDbElementIndex, future_queue::RocksDbFutureQueue, open_unified_db,
    result_index::RocksDbResultIndex, RocksDbMemoryBudget, RocksDbSessionControl,
    RocksDbSessionState, RocksIndexOptions,
};

struct RocksDbQueryConfig {
    pub url: String,
}

impl RocksDbQueryConfig {
    pub fn new() -> Self {
        let base_path = match env::var("ROCKS_PATH") {
            Ok(url) => url,
            Err(_) => "test-data".to_string(),
        };
        // Create unique directory per test instance
        let url = format!("{}/{}", base_path, Uuid::new_v4());

        RocksDbQueryConfig { url }
    }

    #[allow(clippy::unwrap_used)]
    pub fn build_future_queue(
        &self,
        query_id: &drasi_core_types::ComponentId,
    ) -> (
        RocksDbFutureQueue,
        Arc<dyn drasi_core::interface::SessionControl>,
    ) {
        let options = RocksIndexOptions::new(true, false, RocksDbMemoryBudget::default());
        let db = open_unified_db(
            &self.url,
            &drasi_core_types::StorageScope::default(),
            query_id,
            &options,
        )
        .unwrap();
        let session_state = Arc::new(RocksDbSessionState::new(db.clone()));
        let session_control = Arc::new(RocksDbSessionControl::new(session_state.clone()));
        (
            RocksDbFutureQueue::new(db, session_state, options),
            session_control,
        )
    }
}

impl Drop for RocksDbQueryConfig {
    fn drop(&mut self) {
        // Clean up the test-specific directory
        let _ = std::fs::remove_dir_all(&self.url);
    }
}

#[allow(clippy::unwrap_used)]
#[async_trait]
impl QueryTestConfig for RocksDbQueryConfig {
    async fn config_query(&self, builder: QueryBuilder) -> QueryBuilder {
        log::info!("using in RocksDb indexes");
        let query_id = drasi_core_types::ComponentId::generate();

        let options = RocksIndexOptions::new(true, false, RocksDbMemoryBudget::default());

        let db = open_unified_db(
            &self.url,
            &drasi_core_types::StorageScope::default(),
            &query_id,
            &options,
        )
        .unwrap();
        let session_state = Arc::new(RocksDbSessionState::new(db.clone()));

        let element_index =
            RocksDbElementIndex::new(db.clone(), options.clone(), session_state.clone());
        let ari = RocksDbResultIndex::new(db.clone(), session_state.clone(), options.clone());
        let fqi = RocksDbFutureQueue::new(db, session_state.clone(), options);
        let session_control = Arc::new(RocksDbSessionControl::new(session_state));

        element_index.clear().await.unwrap();
        ari.clear().await.unwrap();
        fqi.clear().await.unwrap();

        let element_index = Arc::new(element_index);

        builder
            .with_element_index(element_index.clone())
            .with_archive_index(element_index.clone())
            .with_result_index(Arc::new(ari))
            .with_future_queue(Arc::new(fqi))
            .with_session_control(session_control)
    }
}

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
    use drasi_core::interface::FutureQueue;
    use serial_test::serial;

    #[tokio::test]
    #[serial]
    async fn future_queue_push_always() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (fqi, sc) = test_config.build_future_queue(&query_id);
        fqi.clear().await.unwrap();
        shared_tests::index::future_queue::push_always(&fqi, &sc).await;
    }

    #[tokio::test]
    #[serial]
    async fn future_queue_push_not_exists() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (fqi, sc) = test_config.build_future_queue(&query_id);
        fqi.clear().await.unwrap();
        shared_tests::index::future_queue::push_not_exists(&fqi, &sc).await;
    }

    #[tokio::test]
    #[serial]
    async fn future_queue_clear_removes_all() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (fqi, sc) = test_config.build_future_queue(&query_id);
        shared_tests::index::future_queue::clear_removes_all(&fqi, &sc).await;
    }

    #[tokio::test]
    #[serial]
    async fn future_queue_push_overwrite() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (fqi, sc) = test_config.build_future_queue(&query_id);
        fqi.clear().await.unwrap();
        shared_tests::index::future_queue::push_overwrite(&fqi, &sc).await;
    }

    #[tokio::test]
    #[serial]
    async fn future_queue_same_due_time_entries_are_tracked_separately() {
        let test_config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let (fqi, sc) = test_config.build_future_queue(&query_id);
        shared_tests::index::future_queue::same_due_time_entries_are_tracked_separately(&fqi, &sc)
            .await;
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

mod session {
    use std::sync::Arc;

    use drasi_core::{
        evaluation::functions::aggregation::ValueAccumulator,
        interface::{
            AccumulatorIndex, ElementIndex, FutureQueue, PushType, ResultKey, ResultOwner,
            SessionControl,
        },
        models::{Element, ElementMetadata, ElementPropertyMap, ElementReference},
    };
    use drasi_state_store_rocksdb::{
        element_index::RocksDbElementIndex, future_queue::RocksDbFutureQueue, open_unified_db,
        result_index::RocksDbResultIndex, RocksDbMemoryBudget, RocksDbSessionControl,
        RocksDbSessionState, RocksIndexOptions,
    };
    use serial_test::serial;
    use uuid::Uuid;

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    #[serial]
    async fn session_rollback_discards_writes() {
        let url = format!("test-data/{}", Uuid::new_v4());
        let query_id = drasi_core_types::ComponentId::generate();
        let options = RocksIndexOptions::new(true, false, RocksDbMemoryBudget::default());
        let db = open_unified_db(
            &url,
            &drasi_core_types::StorageScope::default(),
            &query_id,
            &options,
        )
        .unwrap();
        let session_state = Arc::new(RocksDbSessionState::new(db.clone()));
        let element_index =
            RocksDbElementIndex::new(db.clone(), options.clone(), session_state.clone());
        let result_index =
            RocksDbResultIndex::new(db.clone(), session_state.clone(), options.clone());
        let future_queue = RocksDbFutureQueue::new(db, session_state.clone(), options);
        let session_control = RocksDbSessionControl::new(session_state);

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

        // Verify nothing persisted (reads require a session)
        session_control.begin().await.unwrap();

        let elem = element_index.get_element(&element_ref).await.unwrap();
        assert!(elem.is_none(), "element should not persist after rollback");

        let acc = result_index.get(&result_key, &result_owner).await.unwrap();
        assert!(
            acc.is_none(),
            "accumulator should not persist after rollback"
        );

        session_control.rollback().unwrap();

        let due = future_queue.peek_due_time().await.unwrap();
        assert!(due.is_none(), "future queue should be empty after rollback");

        let _ = std::fs::remove_dir_all(&url);
    }

    #[allow(clippy::unwrap_used)]
    #[tokio::test]
    #[serial]
    async fn session_commit_persists_writes() {
        let url = format!("test-data/{}", Uuid::new_v4());
        let query_id = drasi_core_types::ComponentId::generate();
        let options = RocksIndexOptions::new(true, false, RocksDbMemoryBudget::default());
        let db = open_unified_db(
            &url,
            &drasi_core_types::StorageScope::default(),
            &query_id,
            &options,
        )
        .unwrap();
        let session_state = Arc::new(RocksDbSessionState::new(db.clone()));
        let element_index =
            RocksDbElementIndex::new(db.clone(), options.clone(), session_state.clone());
        let result_index =
            RocksDbResultIndex::new(db.clone(), session_state.clone(), options.clone());
        let future_queue = RocksDbFutureQueue::new(db, session_state.clone(), options);
        let session_control = RocksDbSessionControl::new(session_state);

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

        // Verify data persisted (reads require a session)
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

        let due = future_queue.peek_due_time().await.unwrap();
        assert_eq!(due, Some(20));

        let _ = std::fs::remove_dir_all(&url);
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

mod checkpoint_tests {
    use super::*;
    use drasi_core::interface::{CheckpointStore, SessionControl};
    use drasi_state_store_rocksdb::checkpoint::RocksDbCheckpointStore;

    #[tokio::test]
    async fn sequence_counter() {
        let config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let options = RocksIndexOptions::new(false, false, RocksDbMemoryBudget::default());
        let db = open_unified_db(
            &config.url,
            &drasi_core_types::StorageScope::default(),
            &query_id,
            &options,
        )
        .unwrap();
        let session_state = Arc::new(RocksDbSessionState::new(db.clone()));
        let session_control = Arc::new(RocksDbSessionControl::new(session_state.clone()));
        let subject = RocksDbCheckpointStore::new(db, session_state);

        session_control.begin().await.unwrap();
        shared_tests::sequence_counter::sequence_counter(&subject).await;
        session_control.commit().await.unwrap();
    }

    #[tokio::test]
    async fn checkpoint_round_trip() {
        let config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let options = RocksIndexOptions::new(false, false, RocksDbMemoryBudget::default());
        let db = open_unified_db(
            &config.url,
            &drasi_core_types::StorageScope::default(),
            &query_id,
            &options,
        )
        .unwrap();
        let session_state = Arc::new(RocksDbSessionState::new(db.clone()));
        let session_control = Arc::new(RocksDbSessionControl::new(session_state.clone()));
        let subject = RocksDbCheckpointStore::new(db, session_state);

        session_control.begin().await.unwrap();
        shared_tests::sequence_counter::checkpoint_round_trip(&subject).await;
        session_control.commit().await.unwrap();
    }

    #[tokio::test]
    async fn result_sequence_counter() {
        let config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let options = RocksIndexOptions::new(false, false, RocksDbMemoryBudget::default());
        let db = open_unified_db(
            &config.url,
            &drasi_core_types::StorageScope::default(),
            &query_id,
            &options,
        )
        .unwrap();
        let session_state = Arc::new(RocksDbSessionState::new(db.clone()));
        let session_control = Arc::new(RocksDbSessionControl::new(session_state.clone()));
        let subject = RocksDbResultIndex::new(db, session_state, options);

        session_control.begin().await.unwrap();
        shared_tests::sequence_counter::result_sequence_counter(&subject).await;
        session_control.commit().await.unwrap();
    }

    /// Verifies that checkpoints staged inside a session can be read back
    /// WITHOUT an active session. This is the exact startup scenario:
    /// a previous run stages & commits checkpoints, then on restart the
    /// query manager reads them before opening any session.
    #[tokio::test]
    async fn checkpoint_read_outside_session() {
        use bytes::Bytes;

        let config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let options = RocksIndexOptions::new(false, false, RocksDbMemoryBudget::default());
        let db = open_unified_db(
            &config.url,
            &drasi_core_types::StorageScope::default(),
            &query_id,
            &options,
        )
        .unwrap();
        let session_state = Arc::new(RocksDbSessionState::new(db.clone()));
        let session_control = Arc::new(RocksDbSessionControl::new(session_state.clone()));
        let subject = RocksDbCheckpointStore::new(db, session_state);

        // --- Stage checkpoints inside a session and commit ---
        session_control.begin().await.unwrap();

        let pos_pg = Bytes::from_static(&[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]);
        subject
            .stage_checkpoint(
                &drasi_core_types::CheckpointKey::Source(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000333")
                        .expect("fixture UUID"),
                ),
                10,
                Some(&pos_pg),
            )
            .await
            .unwrap();

        let pos_mssql = Bytes::from(vec![0xAA; 20]);
        subject
            .stage_checkpoint(
                &drasi_core_types::CheckpointKey::Source(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000334")
                        .expect("fixture UUID"),
                ),
                20,
                Some(&pos_mssql),
            )
            .await
            .unwrap();

        session_control.commit().await.unwrap();
        // Session is now closed — no active transaction

        // --- Read individual checkpoints without a session ---
        let cp_pg = subject
            .read_checkpoint(&drasi_core_types::CheckpointKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000333")
                    .expect("fixture UUID"),
            ))
            .await
            .expect("read_checkpoint should succeed without a session")
            .expect("expected checkpoint for source-pg");
        assert_eq!(cp_pg.sequence, 10);
        assert_eq!(cp_pg.source_position.as_ref(), Some(&pos_pg));

        let cp_mssql = subject
            .read_checkpoint(&drasi_core_types::CheckpointKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000334")
                    .expect("fixture UUID"),
            ))
            .await
            .expect("read_checkpoint should succeed without a session")
            .expect("expected checkpoint for source-mssql");
        assert_eq!(cp_mssql.sequence, 20);
        assert_eq!(cp_mssql.source_position.as_ref(), Some(&pos_mssql));

        // Non-existent source returns None
        let cp_none = subject
            .read_checkpoint(&drasi_core_types::CheckpointKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000335")
                    .expect("fixture UUID"),
            ))
            .await
            .expect("read_checkpoint should succeed without a session");
        assert!(cp_none.is_none());

        // --- Read all checkpoints without a session ---
        let all = subject
            .read_all_checkpoints()
            .await
            .expect("read_all_checkpoints should succeed without a session");
        assert_eq!(all.len(), 2);
        assert_eq!(
            all[&drasi_core_types::CheckpointKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000333")
                    .expect("fixture UUID")
            )]
                .sequence,
            10
        );
        assert_eq!(
            all[&drasi_core_types::CheckpointKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000333")
                    .expect("fixture UUID")
            )]
                .source_position
                .as_ref(),
            Some(&pos_pg)
        );
        assert_eq!(
            all[&drasi_core_types::CheckpointKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000334")
                    .expect("fixture UUID")
            )]
                .sequence,
            20
        );
        assert_eq!(
            all[&drasi_core_types::CheckpointKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000334")
                    .expect("fixture UUID")
            )]
                .source_position
                .as_ref(),
            Some(&pos_mssql)
        );
    }

    /// Verifies that config hash can be written inside a session and read
    /// back without a session, and that clear_checkpoints works without
    /// a session.
    #[tokio::test]
    async fn config_hash_and_clear_outside_session() {
        use bytes::Bytes;

        let config = RocksDbQueryConfig::new();
        let query_id = drasi_core_types::ComponentId::generate();
        let options = RocksIndexOptions::new(false, false, RocksDbMemoryBudget::default());
        let db = open_unified_db(
            &config.url,
            &drasi_core_types::StorageScope::default(),
            &query_id,
            &options,
        )
        .unwrap();
        let session_state = Arc::new(RocksDbSessionState::new(db.clone()));
        let session_control = Arc::new(RocksDbSessionControl::new(session_state.clone()));
        let subject = RocksDbCheckpointStore::new(db, session_state);

        // --- Write config hash (does not require a session) ---
        subject
            .write_config_hash(42)
            .await
            .expect("write_config_hash should succeed without a session");

        // --- Read config hash without a session ---
        let hash = subject
            .read_config_hash()
            .await
            .expect("read_config_hash should succeed without a session");
        assert_eq!(hash, Some(42));

        // --- Stage a checkpoint, commit, then clear without a session ---
        session_control.begin().await.unwrap();
        let pos = Bytes::from_static(&[0xFF; 10]);
        subject
            .stage_checkpoint(
                &drasi_core_types::CheckpointKey::Source(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000031")
                        .expect("fixture UUID"),
                ),
                5,
                Some(&pos),
            )
            .await
            .unwrap();
        session_control.commit().await.unwrap();

        // Verify it's there
        let cp = subject
            .read_checkpoint(&drasi_core_types::CheckpointKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000031")
                    .expect("fixture UUID"),
            ))
            .await
            .unwrap();
        assert!(cp.is_some());

        // Clear without a session
        subject
            .clear_checkpoints()
            .await
            .expect("clear_checkpoints should succeed without a session");

        // Verify everything is gone
        let cp = subject
            .read_checkpoint(&drasi_core_types::CheckpointKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000031")
                    .expect("fixture UUID"),
            ))
            .await
            .unwrap();
        assert!(cp.is_none());
        let all = subject.read_all_checkpoints().await.unwrap();
        assert!(all.is_empty());
        let hash = subject.read_config_hash().await.unwrap();
        assert!(hash.is_none());
    }
}
