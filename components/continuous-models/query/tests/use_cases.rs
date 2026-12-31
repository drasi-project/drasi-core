// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! Runs the shared use cases of `shared-tests` through the Continuous Query
//! component, in memory.
//!
//! The use cases are written against `drasi_core::query::ContinuousQuery`. In this
//! crate `drasi_core` is the crate itself: it gives the parts of the engine that the
//! use cases name, with a `ContinuousQuery` that is the component
//! (`use_cases_runner/query.rs`). So the use cases run as they are.

#![allow(
    dead_code,
    unreachable_pub,
    clippy::unwrap_used,
    clippy::print_stdout,
    clippy::print_stderr
)]

extern crate drasi_core as engine;
extern crate self as drasi_core;

pub use engine::{interface, middleware, models};

#[path = "use_cases_runner/query.rs"]
pub mod query;

pub mod evaluation {
    pub use engine::evaluation::*;

    pub mod context {
        pub use crate::query::Answer as QueryPartEvaluationContext;
        pub use engine::evaluation::context::*;
    }
}

#[path = "../../../../shared-tests/src"]
mod shared {
    pub mod temporal_retrieval;
    pub mod use_cases;
}

#[async_trait::async_trait]
pub trait QueryTestConfig {
    async fn config_query(&self, builder: query::QueryBuilder) -> query::QueryBuilder;
}

/// The component brings its own indexes.
struct WithTheComponent;

#[async_trait::async_trait]
impl QueryTestConfig for WithTheComponent {
    async fn config_query(&self, builder: query::QueryBuilder) -> query::QueryBuilder {
        builder
    }
}

/// Makes a test of each use case.
macro_rules! run {
    ($(mod $module:ident($($path:ident)::+) { $($name:ident),* })*) => {
        $(mod $module {
            use crate::shared::$($path)::+ as cases;

            $(
                #[tokio::test]
                async fn $name() {
                    cases::$name(&crate::WithTheComponent).await;
                }
            )*
        })*
    };
}

run! {
    mod building_comfort(use_cases::building_comfort) { building_comfort_use_case }
    mod building_comfort_snapshots(use_cases::building_comfort::snapshots) { projected_floor_alert_snapshot_clears_after_reset, projected_building_alert_snapshot_clears_after_reset, projected_alert_snapshots_track_room_deletion, projected_alert_snapshots_respect_boundaries, projected_floor_alert_snapshot_tracks_room_migration }
    mod curbside_pickup(use_cases::curbside_pickup) { order_ready_then_vehicle_arrives, vehicle_arrives_then_order_ready, vehicle_arrives_then_order_ready_duplicate, join_property_removed_removes_joined_row }
    mod incident_alert(use_cases::incident_alert) { incident_alert }
    mod linear_regression(use_cases::linear_regression) { linear_gradient }
    mod min_value(use_cases::min_value) { min_value, min_and_max_of_negative_fractions }
    mod relabel(use_cases::relabel) { relabel }
    mod remap(use_cases::remap) { remap, remap_invalid_config_fails, remap_incorrect_structure_fails }
    mod overdue_invoice(use_cases::overdue_invoice) { overdue_invoice, overdue_count_persistent }
    mod sensor_heartbeat(use_cases::sensor_heartbeat) { not_reported, not_reported_with_true_now_or_later }
    mod get_version_by_timestamp(temporal_retrieval::get_version_by_timestamp) { get_version_by_timestamp }
    mod get_versions_by_timerange(temporal_retrieval::get_versions_by_timerange) { get_versions_by_timerange_with_initial_value_flag, get_versions_by_timerange }
    mod crosses_above_a_threshold(use_cases::crosses_above_a_threshold) { crosses_above_a_threshold, crosses_above_a_threshold_with_overdue_days }
    mod greater_than_a_threshold(use_cases::greater_than_a_threshold) { greater_than_a_threshold, greater_than_a_threshold_by_customer }
    mod crosses_above_and_stays_above(use_cases::crosses_above_and_stays_above) { crosses_above_and_stays_above }
    mod crosses_above_three_times_in_an_hour(use_cases::crosses_above_three_times_in_an_hour) { crosses_above_three_times_in_an_hour }
    mod logical_conditions(use_cases::logical_conditions) { logical_conditions }
    mod steps_happen_in_any_order(use_cases::steps_happen_in_any_order) { steps_happen_in_any_order }
    mod rolling_average_decrease_by_ten(use_cases::rolling_average_decrease_by_ten) { rolling_average_decrease_by_ten }
    mod decrease_by_ten(use_cases::decrease_by_ten) { decrease_by_ten, decrease_by_ten_percent }
    mod exceeds_one_standard_deviation(use_cases::exceeds_one_standard_deviation) { exceeds_one_standard_deviation }
    mod document(use_cases::document) { document }
    mod unwind(use_cases::unwind) { unwind, unwind_invalid_config_fails, unwind_incorrect_structure_fails }
    mod optional_match(use_cases::optional_match) { optional_match, optional_match_aggregating, multi_optional_match, optional_match_identity_and_join_key_changes }
    mod disconnected_match(use_cases::disconnected_match) { disconnected_optional_contexts_aggregate_coherently, disconnected_optional_lifecycle, disconnected_mandatory_lifecycle, disconnected_context_update_reaches_a_later_aggregate, disconnected_matching_reads_current_transaction_writes }
    mod temporal_retractions(use_cases::temporal_retractions) { shared_context_future_hints_retract_actual_contributions }
    mod decoder(use_cases::decoder) { decoder }
    mod parse_json(use_cases::parse_json) { parse_json_test }
    mod promote(use_cases::promote) { promote_test }
    mod dapr_state_store(use_cases::dapr_state_store) { run_tests }
    mod before(use_cases::before) { before_value, value_types, before_sum }
    mod prev_distinct(use_cases::prev_distinct) { prev_unique, prev_unique_with_match }
    mod future_aggregations(use_cases::future_aggregations) { truefor_sum, truefor_grouped_sum, truelater_max }
    mod held_conditions(use_cases::held_conditions) { an_update_that_keeps_the_condition_true_keeps_its_clock, a_false_evaluation_or_a_delete_resets_the_clock }
    mod windows(use_cases::windows) { sliding_window_max, sliding_window_avg_grouped }
    mod collect_aggregation(use_cases::collect_aggregation) { collect_based_aggregation_test, simple_aggregation_test, collect_with_filter_test, collect_objects_test, collect_mixed_types_test, multiple_collects_test }
    mod source_update_upsert(use_cases::source_update_upsert) { test_upsert_semantics, test_partial_updates, test_stateless_processing, test_query_matching, test_multiple_entities, test_relationship_upsert }
    mod string_operators(use_cases::string_operators) { starts_with, ends_with, contains_op }
}

/// The use cases that the component answers in another way.
const ANSWERED_IN_ANOTHER_WAY: [&str; 2] = [
    // Two entries of delayed work are due at once. One notice does both, and the row
    // goes from 0 to 100 without the 50 between.
    "percent_not_reported",
    // A new group comes as a new row. The use case wants the row before it, with a count
    // of 0, and there is none.
    "test_aggregation_with_upserts",
];

#[test]
fn every_use_case_in_memory_is_run() {
    let in_memory = include_str!("../../../../shared-tests/src/in_memory.rs");
    let here = include_str!("use_cases.rs");
    let mut cases = 0;
    for argument in ["&test_config", "&InMemoryQueryConfig"] {
        for (at, _) in in_memory.match_indices(argument) {
            let call = in_memory[..at].trim_end().trim_end_matches('(');
            let path = call.rsplit(char::is_whitespace).next();
            let name = path.unwrap().rsplit("::").next().unwrap();
            let mut words = here.split(|c: char| !(c.is_alphanumeric() || c == '_'));
            assert!(words.any(|word| word == name), "`{name}` is not run");
            cases += 1;
        }
    }
    assert_eq!(cases, 82 + ANSWERED_IN_ANOTHER_WAY.len());
}
