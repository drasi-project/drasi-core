// Copyright 2026 The Drasi Authors.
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

//! Full `shared-tests` behavioral conformance suite for `drasi-index-cosmosdb`
//! against the Dockerized Azure Cosmos DB Linux vNext emulator.
//!
//! Run locally with Docker:
//! `cargo test -p drasi-index-cosmosdb --test scenario_tests -- --ignored --test-threads=1`

#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use drasi_core::{
    index_cache::{
        cached_element_index::CachedElementIndex, cached_result_index::CachedResultIndex,
    },
    interface::{ElementIndex, SessionControl},
    query::QueryBuilder,
};
use drasi_index_cosmosdb::{
    element_index::CosmosElementIndex, future_queue::CosmosFutureQueue,
    result_index::CosmosResultIndex, CosmosDbIndexProvider, CosmosSessionControl,
    CosmosSessionState,
};
use shared_tests::cosmos_helpers::{setup_cosmos_emulator, CosmosEmulatorGuard};
use shared_tests::QueryTestConfig;
use tokio::sync::OnceCell;
use uuid::Uuid;

struct SharedCosmos {
    _guard: CosmosEmulatorGuard,
    provider: CosmosDbIndexProvider,
}

static SHARED_COSMOS: OnceCell<SharedCosmos> = OnceCell::const_new();

async fn shared_cosmos() -> &'static SharedCosmos {
    SHARED_COSMOS
        .get_or_init(|| async {
            let guard = setup_cosmos_emulator().await;
            let provider = CosmosDbIndexProvider::with_account_key(
                guard.endpoint(),
                guard.key(),
                "drasi_scenario_tests",
                "indexes",
            )
            .with_emulator_mode(true)
            .with_auto_create_resources(true)
            .with_enable_archive(true);
            // Warm container creation once for all tests.
            let _ = provider.container_client().await.unwrap();
            SharedCosmos {
                _guard: guard,
                provider,
            }
        })
        .await
}

struct CosmosQueryConfig {
    use_cache: bool,
    element_index: Mutex<Option<Arc<dyn ElementIndex>>>,
}

impl CosmosQueryConfig {
    pub async fn new(use_cache: bool) -> Self {
        let _ = shared_cosmos().await;
        Self {
            use_cache,
            element_index: Mutex::new(None),
        }
    }

    pub async fn build_future_queue(
        &self,
        query_id: &str,
    ) -> (CosmosFutureQueue, Arc<dyn SessionControl>) {
        let container = shared_cosmos()
            .await
            .provider
            .container_client()
            .await
            .unwrap();
        let session_state = Arc::new(CosmosSessionState::new(query_id, container));
        let session_control = Arc::new(CosmosSessionControl::new(session_state.clone()));
        (
            CosmosFutureQueue::new(query_id, session_state),
            session_control,
        )
    }

    pub fn get_element_index(&self) -> Arc<dyn ElementIndex> {
        self.element_index.lock().unwrap().clone().unwrap()
    }
}

#[async_trait]
impl QueryTestConfig for CosmosQueryConfig {
    async fn config_query(&self, builder: QueryBuilder) -> QueryBuilder {
        let query_id = format!("test-{}", Uuid::new_v4());
        let container = shared_cosmos()
            .await
            .provider
            .container_client()
            .await
            .unwrap();

        let session_state = Arc::new(CosmosSessionState::new(&query_id, container));
        let session_control = Arc::new(CosmosSessionControl::new(session_state.clone()));

        let element_index = Arc::new(CosmosElementIndex::new(
            &query_id,
            true,
            session_state.clone(),
        ));
        let archive_index = element_index.clone();
        let ari = CosmosResultIndex::new(&query_id, session_state.clone());
        let fq = CosmosFutureQueue::new(&query_id, session_state);

        *self.element_index.lock().unwrap() = Some(element_index.clone());

        if self.use_cache {
            let cached_ei = Arc::new(CachedElementIndex::new(element_index, 3));
            let cached_ari = Arc::new(CachedResultIndex::new(Arc::new(ari), 3));
            builder
                .with_element_index(cached_ei)
                .with_archive_index(archive_index)
                .with_result_index(cached_ari)
                .with_future_queue(Arc::new(fq))
                .with_session_control(session_control)
        } else {
            builder
                .with_element_index(element_index)
                .with_archive_index(archive_index)
                .with_result_index(Arc::new(ari))
                .with_future_queue(Arc::new(fq))
                .with_session_control(session_control)
        }
    }
}

mod building_comfort {
    use super::CosmosQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn building_comfort_use_case() {
        let test_config = CosmosQueryConfig::new(false).await;
        building_comfort::building_comfort_use_case(&test_config).await;
        let element_index = test_config.get_element_index();
        element_index.clear().await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn projected_floor_alert_snapshot_clears_after_reset() {
        let test_config = CosmosQueryConfig::new(false).await;
        building_comfort::snapshots::projected_floor_alert_snapshot_clears_after_reset(
            &test_config,
        )
        .await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn projected_building_alert_snapshot_clears_after_reset() {
        let test_config = CosmosQueryConfig::new(false).await;
        building_comfort::snapshots::projected_building_alert_snapshot_clears_after_reset(
            &test_config,
        )
        .await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn projected_alert_snapshots_track_room_deletion() {
        let test_config = CosmosQueryConfig::new(false).await;
        building_comfort::snapshots::projected_alert_snapshots_track_room_deletion(&test_config)
            .await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn projected_alert_snapshots_respect_boundaries() {
        let test_config = CosmosQueryConfig::new(false).await;
        building_comfort::snapshots::projected_alert_snapshots_respect_boundaries(&test_config)
            .await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn projected_floor_alert_snapshot_tracks_room_migration() {
        let test_config = CosmosQueryConfig::new(false).await;
        building_comfort::snapshots::projected_floor_alert_snapshot_tracks_room_migration(
            &test_config,
        )
        .await;
    }
}

mod curbside_pickup {
    use super::CosmosQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn order_ready_then_vehicle_arrives() {
        let test_config = CosmosQueryConfig::new(false).await;
        curbside_pickup::order_ready_then_vehicle_arrives(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn vehicle_arrives_then_order_ready() {
        let test_config = CosmosQueryConfig::new(false).await;
        curbside_pickup::vehicle_arrives_then_order_ready(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn vehicle_arrives_then_order_ready_duplicate() {
        let test_config = CosmosQueryConfig::new(false).await;
        curbside_pickup::vehicle_arrives_then_order_ready_duplicate(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn order_ready_then_vehicle_arrives_with_cache() {
        let test_config = CosmosQueryConfig::new(true).await;
        curbside_pickup::order_ready_then_vehicle_arrives(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn vehicle_arrives_then_order_ready_with_cache() {
        let test_config = CosmosQueryConfig::new(true).await;
        curbside_pickup::vehicle_arrives_then_order_ready(&test_config).await;
    }
}

mod incident_alert {
    use super::CosmosQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn incident_alert() {
        let test_config = CosmosQueryConfig::new(false).await;
        incident_alert::incident_alert(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn incident_alert_with_cache() {
        let test_config = CosmosQueryConfig::new(true).await;
        incident_alert::incident_alert(&test_config).await;
    }
}

mod min_value {
    use super::CosmosQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn min_value() {
        let test_config = CosmosQueryConfig::new(false).await;
        min_value::min_value(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn min_value_with_cache() {
        let test_config = CosmosQueryConfig::new(true).await;
        min_value::min_value(&test_config).await;
    }
}

mod overdue_invoice {
    use super::CosmosQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn overdue_invoice() {
        let test_config = CosmosQueryConfig::new(false).await;
        overdue_invoice::overdue_invoice(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn overdue_count_persistent() {
        let test_config = CosmosQueryConfig::new(false).await;
        overdue_invoice::overdue_count_persistent(&test_config).await;
    }
}

mod sensor_heartbeat {
    use super::CosmosQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn not_reported() {
        let test_config = CosmosQueryConfig::new(false).await;
        sensor_heartbeat::not_reported(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn percent_not_reported() {
        let test_config = CosmosQueryConfig::new(false).await;
        sensor_heartbeat::percent_not_reported(&test_config).await;
    }
}

mod temporal_retrieval {
    use super::CosmosQueryConfig;
    use shared_tests::temporal_retrieval::get_version_by_timestamp;
    use shared_tests::temporal_retrieval::get_versions_by_timerange;

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn get_version_by_timestamp() {
        let test_config = CosmosQueryConfig::new(false).await;
        get_version_by_timestamp::get_version_by_timestamp(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn get_versions_by_range() {
        let test_config = CosmosQueryConfig::new(false).await;
        get_versions_by_timerange::get_versions_by_timerange(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn get_versions_by_range_with_initial_value() {
        let test_config = CosmosQueryConfig::new(false).await;
        get_versions_by_timerange::get_versions_by_timerange_with_initial_value_flag(&test_config)
            .await;
    }
}

mod greater_than_a_threshold {
    use super::CosmosQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn greater_than_a_threshold() {
        let test_config = CosmosQueryConfig::new(false).await;
        greater_than_a_threshold::greater_than_a_threshold(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn greater_than_a_threshold_by_customer() {
        let test_config = CosmosQueryConfig::new(false).await;
        greater_than_a_threshold::greater_than_a_threshold_by_customer(&test_config).await;
    }
}

mod steps_happen_in_any_order {
    use super::CosmosQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn steps_happen_in_any_order() {
        let test_config = CosmosQueryConfig::new(false).await;
        steps_happen_in_any_order::steps_happen_in_any_order(&test_config).await;
    }
}

mod linear_regression {
    use super::CosmosQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn linear_gradient() {
        let test_config = CosmosQueryConfig::new(false).await;
        linear_regression::linear_gradient(&test_config).await;
    }
}

mod index {
    use super::CosmosQueryConfig;
    use drasi_core::interface::FutureQueue;
    use uuid::Uuid;

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn future_queue_push_always() {
        let test_config = CosmosQueryConfig::new(false).await;
        let (fqi, sc) = test_config
            .build_future_queue(format!("test-{}", Uuid::new_v4()).as_str())
            .await;
        fqi.clear().await.unwrap();
        shared_tests::index::future_queue::push_always(&fqi, &sc).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn future_queue_push_not_exists() {
        let test_config = CosmosQueryConfig::new(false).await;
        let (fqi, sc) = test_config
            .build_future_queue(format!("test-{}", Uuid::new_v4()).as_str())
            .await;
        fqi.clear().await.unwrap();
        shared_tests::index::future_queue::push_not_exists(&fqi, &sc).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn future_queue_clear_removes_all() {
        let test_config = CosmosQueryConfig::new(false).await;
        let (fqi, sc) = test_config
            .build_future_queue(format!("test-{}", Uuid::new_v4()).as_str())
            .await;
        shared_tests::index::future_queue::clear_removes_all(&fqi, &sc).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn future_queue_push_overwrite() {
        let test_config = CosmosQueryConfig::new(false).await;
        let (fqi, sc) = test_config
            .build_future_queue(format!("test-{}", Uuid::new_v4()).as_str())
            .await;
        fqi.clear().await.unwrap();
        shared_tests::index::future_queue::push_overwrite(&fqi, &sc).await;
    }
}

mod before {
    use super::CosmosQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn before_value() {
        let test_config = CosmosQueryConfig::new(false).await;
        before::before_value(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn before_value_types() {
        let test_config = CosmosQueryConfig::new(false).await;
        before::value_types(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn before_sum() {
        let test_config = CosmosQueryConfig::new(false).await;
        before::before_sum(&test_config).await;
    }
}

mod prev_unique {
    use super::CosmosQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn prev_unique() {
        let test_config = CosmosQueryConfig::new(false).await;
        prev_distinct::prev_unique(&test_config).await;
    }
}

mod collect_aggregation {
    use super::CosmosQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn collect_based_aggregation_test() {
        let test_config = CosmosQueryConfig::new(false).await;
        collect_aggregation::collect_based_aggregation_test(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn simple_aggregation_test() {
        let test_config = CosmosQueryConfig::new(false).await;
        collect_aggregation::simple_aggregation_test(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn collect_with_filter() {
        let test_config = CosmosQueryConfig::new(false).await;
        collect_aggregation::collect_with_filter_test(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn collect_objects() {
        let test_config = CosmosQueryConfig::new(false).await;
        collect_aggregation::collect_objects_test(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn collect_mixed_types() {
        let test_config = CosmosQueryConfig::new(false).await;
        collect_aggregation::collect_mixed_types_test(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn multiple_collects() {
        let test_config = CosmosQueryConfig::new(false).await;
        collect_aggregation::multiple_collects_test(&test_config).await;
    }
}

mod source_update_upsert {
    use super::CosmosQueryConfig;
    use shared_tests::use_cases::*;

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn test_upsert_semantics() {
        let test_config = CosmosQueryConfig::new(false).await;
        source_update_upsert::test_upsert_semantics(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn test_partial_updates() {
        let test_config = CosmosQueryConfig::new(false).await;
        source_update_upsert::test_partial_updates(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn test_stateless_processing() {
        let test_config = CosmosQueryConfig::new(false).await;
        source_update_upsert::test_stateless_processing(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn test_query_matching() {
        let test_config = CosmosQueryConfig::new(false).await;
        source_update_upsert::test_query_matching(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn test_multiple_entities() {
        let test_config = CosmosQueryConfig::new(false).await;
        source_update_upsert::test_multiple_entities(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn test_relationship_upsert() {
        let test_config = CosmosQueryConfig::new(false).await;
        source_update_upsert::test_relationship_upsert(&test_config).await;
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn test_aggregation_with_upserts() {
        let test_config = CosmosQueryConfig::new(false).await;
        source_update_upsert::test_aggregation_with_upserts(&test_config).await;
    }
}

mod checkpoint_tests {
    use super::*;
    use drasi_core::interface::{AccumulatorIndex, SessionControl};
    use drasi_index_cosmosdb::CosmosCheckpointStore;

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn sequence_counter() {
        let container = shared_cosmos()
            .await
            .provider
            .container_client()
            .await
            .unwrap();
        let query_id = format!("test-{}", Uuid::new_v4());

        let session_state = Arc::new(CosmosSessionState::new(&query_id, container));
        let session_control = CosmosSessionControl::new(session_state.clone());
        let subject = CosmosCheckpointStore::new(&query_id, session_state);

        session_control.begin().await.unwrap();
        shared_tests::sequence_counter::sequence_counter(&subject).await;
        session_control.commit().await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn checkpoint_round_trip() {
        let container = shared_cosmos()
            .await
            .provider
            .container_client()
            .await
            .unwrap();
        let query_id = format!("test-{}", Uuid::new_v4());

        let session_state = Arc::new(CosmosSessionState::new(&query_id, container));
        let session_control = CosmosSessionControl::new(session_state.clone());
        let subject = CosmosCheckpointStore::new(&query_id, session_state);

        session_control.begin().await.unwrap();
        shared_tests::sequence_counter::checkpoint_round_trip(&subject).await;
        session_control.commit().await.unwrap();
    }

    #[tokio::test]
    #[ignore = "requires Docker for Cosmos DB emulator"]
    async fn result_sequence_counter() {
        let container = shared_cosmos()
            .await
            .provider
            .container_client()
            .await
            .unwrap();
        let query_id = format!("test-{}", Uuid::new_v4());

        let session_state = Arc::new(CosmosSessionState::new(&query_id, container));
        let session_control = CosmosSessionControl::new(session_state.clone());
        let subject = CosmosResultIndex::new(&query_id, session_state);

        subject.clear().await.unwrap();
        session_control.begin().await.unwrap();
        shared_tests::sequence_counter::result_sequence_counter(&subject).await;
        session_control.commit().await.unwrap();
    }
}
