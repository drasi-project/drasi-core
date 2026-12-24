// Copyright 2025 The Drasi Authors.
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

use anyhow::{Context, Result};
use async_trait::async_trait;
use log::{debug, error, info, warn};
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::RwLock;

// Import drasi-core components
use drasi_core::{
    evaluation::context::{QueryPartEvaluationContext, QueryVariables},
    evaluation::functions::FunctionRegistry,
    evaluation::variable_value::VariableValue,
    in_memory_index::in_memory_checkpoint_store::InMemoryCheckpointStore,
    interface::{
        CheckpointStore, IndexError, LiveResultsWriter, OutboxWriter, RowMutation, SessionControl,
        SessionGuard,
    },
    middleware::MiddlewareTypeRegistry,
    query::{ContinuousQuery, QueryBuilder},
};
use drasi_functions_cypher::CypherFunctionSet;
use drasi_functions_gql::GQLFunctionSet;
use drasi_query_ast::api::{QueryConfiguration, QueryParser};
use drasi_query_cypher::CypherParser;
use drasi_query_gql::GQLParser;

use crate::channels::*;
use crate::component_graph::{
    is_valid_transition, ComponentGraph, ComponentKind, ComponentUpdateSender,
};
use crate::config::SourceSubscriptionSettings;
use crate::config::{QueryConfig, QueryLanguage, QueryRuntime};
use crate::managers::{
    log_component_error, log_component_start, log_component_stop, ComponentLogKey,
    ComponentLogRegistry,
};
use crate::metrics::QueryOutputMetrics;
use crate::queries::label_extractor::{LabelExtractor, QueryLabels};
use crate::queries::output_state::{
    next_output_generation, reconcile_durable_output, DurableOutputInconsistency, FetchError,
    OutboxGap, OutboxResponse, QueryOutputState, SnapshotResponse,
};
use crate::queries::priority_queue::RankedSourceEvent;
use crate::queries::PriorityQueue;
use crate::queries::QueryBase;
use crate::sources::FutureQueueSource;
use crate::sources::Source;
use crate::sources::SourceManager;
use tracing::Instrument;

/// Default query configuration
struct DefaultQueryConfig;

impl QueryConfiguration for DefaultQueryConfig {
    fn get_aggregating_function_names(&self) -> HashSet<String> {
        let mut set = HashSet::new();
        set.insert("count".into());
        set.insert("sum".into());
        set.insert("min".into());
        set.insert("max".into());
        set.insert("avg".into());
        set.insert("collect".into());
        set.insert("stdev".into());
        set.insert("stdevp".into());
        set
    }
}

/// Convert QueryVariables (`BTreeMap<Box<str>, VariableValue>`) to JSON
fn convert_query_variables_to_json(vars: &QueryVariables) -> serde_json::Value {
    let mut result = serde_json::Map::new();
    for (key, value) in vars.iter() {
        result.insert(key.to_string(), convert_variable_value_to_json(value));
    }
    serde_json::Value::Object(result)
}

/// Convert a single VariableValue to JSON
fn convert_variable_value_to_json(value: &VariableValue) -> serde_json::Value {
    match value {
        VariableValue::Null => serde_json::Value::Null,
        VariableValue::Bool(b) => serde_json::Value::Bool(*b),
        VariableValue::Float(f) => {
            if f.is_f64() {
                // from_f64 returns None for NaN/Infinity, but is_f64() already checks finiteness
                let s = f.to_string();
                s.parse::<f64>()
                    .ok()
                    .and_then(serde_json::Number::from_f64)
                    .map(serde_json::Value::Number)
                    .unwrap_or_else(|| serde_json::Value::String(s))
            } else {
                serde_json::Value::String(f.to_string())
            }
        }
        VariableValue::Integer(i) => {
            if let Some(val) = i.as_i64() {
                serde_json::Value::Number(serde_json::Number::from(val))
            } else if let Some(val) = i.as_u64() {
                serde_json::Value::Number(serde_json::Number::from(val))
            } else {
                serde_json::Value::String(i.to_string())
            }
        }
        VariableValue::String(s) => serde_json::Value::String(s.clone()),
        VariableValue::List(list) => {
            serde_json::Value::Array(list.iter().map(convert_variable_value_to_json).collect())
        }
        VariableValue::Object(map) => {
            let mut result = serde_json::Map::new();
            for (k, v) in map.iter() {
                result.insert(k.clone(), convert_variable_value_to_json(v));
            }
            serde_json::Value::Object(result)
        }
        VariableValue::Date(d) => serde_json::Value::String(d.to_string()),
        VariableValue::LocalTime(t) => serde_json::Value::String(t.to_string()),
        VariableValue::ZonedTime(t) => serde_json::Value::String(t.to_string()),
        // Query/reaction output uses plain strings for temporal values.
        // The tagged datetime envelope in ElementValue JSON is internal-only.
        VariableValue::LocalDateTime(dt) => serde_json::Value::String(dt.to_string()),
        VariableValue::ZonedDateTime(dt) => serde_json::Value::String(dt.datetime().to_rfc3339()),
        VariableValue::Duration(d) => serde_json::Value::String(d.to_string()),
        // For complex types, convert to string representation
        _ => serde_json::Value::String(format!("{value:?}")),
    }
}

/// Compute per-source priority-queue ranks for same-timestamp tie-breaking.
///
/// Ranks follow the query's declared `sources` order. Among buffered events at
/// the same timestamp, all events from an earlier source precede those from a
/// later source; sequence orders events within each source. This is a merge
/// policy, not arrival ordering or coordination with sources yet to deliver.
pub(super) fn compute_source_ranks(source_count: usize) -> Vec<u32> {
    (0..source_count).map(|index| index as u32).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use drasi_core::in_memory_index::{
        in_memory_live_results_writer::InMemoryLiveResultsWriter,
        in_memory_outbox_writer::InMemoryOutboxWriter,
    };
    use serde_json::json;

    const SIGNATURE: u64 = 13_660_005_145_781_501_189;

    fn test_output_stores() -> DurableOutputStores {
        DurableOutputStores {
            checkpoint_store: Arc::new(InMemoryCheckpointStore::new()),
            outbox_writer: Some(Arc::new(InMemoryOutboxWriter::new())),
            live_results_writer: Some(Arc::new(InMemoryLiveResultsWriter::new())),
        }
    }

    fn update_diff(grouping_keys: Option<Vec<String>>) -> ResultDiff {
        ResultDiff::Update {
            data: json!({"id": "node", "value": 2}),
            before: json!({"id": "node", "value": 1}),
            after: json!({"id": "node", "value": 2}),
            grouping_keys,
            row_signature: SIGNATURE,
        }
    }

    async fn stage_test_output(
        diffs: &[ResultDiff],
        state: &RwLock<QueryOutputState>,
        stores: &DurableOutputStores,
    ) -> QueryResult {
        let result = stage_durable_query_output(
            diffs,
            "source",
            "query",
            state,
            &stores.outbox_writer,
            &stores.live_results_writer,
            &Some(stores.checkpoint_store.clone()),
            crate::profiling::ProfilingMetadata::with_source_timestamp(123),
        )
        .await
        .expect("stage production output")
        .expect("nonempty durable output");
        state
            .write()
            .await
            .apply_committed_sequence(result.sequence, diffs, result.clone());
        result
    }

    #[rstest::rstest]
    #[case::absent(None)]
    #[case::present(Some(vec!["id".to_string()]))]
    #[case::empty(Some(Vec::new()))]
    #[tokio::test]
    async fn persisted_update_grouping_keys_round_trip(#[case] grouping_keys: Option<Vec<String>>) {
        let stores = test_output_stores();
        let state = RwLock::new(QueryOutputState::new(10));
        let added = stage_test_output(
            &[ResultDiff::Add {
                data: json!({"id": "node", "value": 1}),
                row_signature: SIGNATURE,
            }],
            &state,
            &stores,
        )
        .await;
        let updated = stage_test_output(&[update_diff(grouping_keys)], &state, &stores).await;

        let (rows, entries, sequence, generation) = load_durable_output("query", &stores, 10)
            .await
            .expect("production output must hydrate");
        assert_eq!((sequence, generation), (2, 0));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[&SIGNATURE], json!({"id": "node", "value": 2}));
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.sequence)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
        for (restored, original) in entries.iter().zip([added, updated]) {
            assert_eq!(
                serde_json::to_value(restored.as_ref()).unwrap(),
                serde_json::to_value(original).unwrap()
            );
        }
    }

    #[tokio::test]
    async fn persisted_other_result_variants_round_trip() {
        let stores = test_output_stores();
        let state = RwLock::new(QueryOutputState::new(10));
        let result = stage_test_output(
            &[
                ResultDiff::Aggregation {
                    before: None,
                    after: json!({"count": 1}),
                    row_signature: SIGNATURE,
                },
                ResultDiff::Aggregation {
                    before: Some(json!({"count": 1})),
                    after: json!({"count": 2}),
                    row_signature: SIGNATURE,
                },
                ResultDiff::Delete {
                    data: json!({"count": 2}),
                    row_signature: SIGNATURE,
                },
                ResultDiff::Noop,
            ],
            &state,
            &stores,
        )
        .await;
        let (rows, entries, sequence, _) = load_durable_output("query", &stores, 10).await.unwrap();
        assert!(rows.is_empty());
        assert_eq!(sequence, 1);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            serde_json::to_value(entries[0].as_ref()).unwrap(),
            serde_json::to_value(result).unwrap()
        );
    }

    #[tokio::test]
    async fn persisted_valid_compact_records_and_new_named_updates_remain_readable() {
        let stores = test_output_stores();
        let state = RwLock::new(QueryOutputState::new(10));
        let writer = stores.outbox_writer.as_ref().unwrap();
        let mut expected = Vec::new();
        for diff in [
            ResultDiff::Add {
                data: json!({"id": "node", "value": 1}),
                row_signature: SIGNATURE,
            },
            update_diff(Some(vec!["id".to_string()])),
            update_diff(Some(Vec::new())),
        ] {
            let result = stage_test_output(&[diff], &state, &stores).await;
            // Replace the payload with the pre-fix writer's compact encoding.
            writer
                .append(
                    "query",
                    result.sequence,
                    &rmp_serde::to_vec(&result).unwrap(),
                )
                .await
                .unwrap();
            expected.push(result);
        }
        let (rows, entries, sequence, generation) =
            load_durable_output("query", &stores, 10).await.unwrap();
        assert_eq!(sequence, 3);
        state
            .write()
            .await
            .hydrate(rows, entries, sequence, generation);
        expected.push(stage_test_output(&[update_diff(None)], &state, &stores).await);

        // Named records also support omitting QueryResult's optional profiling field.
        let mut unprofiled = stage_test_output(&[ResultDiff::Noop], &state, &stores).await;
        unprofiled.profiling = None;
        writer
            .append(
                "query",
                unprofiled.sequence,
                &rmp_serde::to_vec_named(&unprofiled).unwrap(),
            )
            .await
            .unwrap();
        expected.push(unprofiled);

        let (_, entries, sequence, _) = load_durable_output("query", &stores, 10).await.unwrap();
        assert_eq!(sequence, 5);
        assert_eq!(entries.len(), expected.len());
        for (restored, original) in entries.iter().zip(expected) {
            assert_eq!(
                serde_json::to_value(restored.as_ref()).unwrap(),
                serde_json::to_value(original).unwrap()
            );
        }
    }

    #[tokio::test]
    async fn persisted_malformed_compact_update_fails_without_discarding_records() {
        let stores = test_output_stores();
        let state = RwLock::new(QueryOutputState::new(10));
        let result = stage_test_output(&[update_diff(None)], &state, &stores).await;
        let bytes = rmp_serde::to_vec(&result).unwrap();
        let writer = stores.outbox_writer.as_ref().unwrap();
        writer.append("query", 1, &bytes).await.unwrap();

        let error = load_durable_output("query", &stores, 10)
            .await
            .expect_err("the writer fix does not repair malformed legacy records");
        match error {
            DurableOutputInconsistency::CorruptOutbox { sequence, message } => {
                assert_eq!(sequence, 1);
                assert!(message.contains("expected a sequence"), "{message}");
                assert!(message.contains(&SIGNATURE.to_string()), "{message}");
            }
            other => panic!("expected a visible outbox decode failure, got {other}"),
        }
        assert_eq!(
            writer.read_from("query", 0).await.unwrap(),
            vec![(1, bytes)]
        );
    }

    use chrono::{Duration as ChronoDuration, FixedOffset, NaiveDate, NaiveTime, TimeZone};
    use drasi_core::evaluation::variable_value::{
        duration::Duration as VarDuration, zoned_datetime::ZonedDateTime as VarZonedDateTime,
        zoned_time::ZonedTime as VarZonedTime, VariableValue,
    };

    #[test]
    fn temporal_values_serialize_as_plain_strings() {
        let date = NaiveDate::from_ymd_opt(2024, 6, 15).expect("valid date");
        let local_time = NaiveTime::from_hms_micro_opt(10, 30, 45, 123_456).expect("valid time");
        let offset = FixedOffset::east_opt(3600).expect("valid fixed offset");
        let zoned_time = VarZonedTime::new(local_time, offset);
        let local_datetime = date
            .and_hms_micro_opt(10, 30, 45, 123_456)
            .expect("valid local datetime");
        let zoned_datetime = VarZonedDateTime::new(
            offset
                .with_ymd_and_hms(2024, 6, 15, 10, 30, 45)
                .single()
                .expect("valid zoned datetime"),
            Some("Europe/Berlin".to_string()),
        );
        let duration = VarDuration::new(ChronoDuration::seconds(90), 0, 0);

        let date_json = convert_variable_value_to_json(&VariableValue::Date(date));
        assert_eq!(date_json, serde_json::Value::String(date.to_string()));

        let local_time_json = convert_variable_value_to_json(&VariableValue::LocalTime(local_time));
        assert_eq!(
            local_time_json,
            serde_json::Value::String(local_time.to_string())
        );

        let zoned_time_json = convert_variable_value_to_json(&VariableValue::ZonedTime(zoned_time));
        assert_eq!(
            zoned_time_json,
            serde_json::Value::String(zoned_time.to_string())
        );

        let local_datetime_json =
            convert_variable_value_to_json(&VariableValue::LocalDateTime(local_datetime));
        assert_eq!(
            local_datetime_json,
            serde_json::Value::String(local_datetime.to_string())
        );

        let zoned_datetime_json =
            convert_variable_value_to_json(&VariableValue::ZonedDateTime(zoned_datetime.clone()));
        assert_eq!(
            zoned_datetime_json,
            serde_json::Value::String(zoned_datetime.datetime().to_rfc3339())
        );

        let duration_json =
            convert_variable_value_to_json(&VariableValue::Duration(duration.clone()));
        assert_eq!(
            duration_json,
            serde_json::Value::String(duration.to_string())
        );
    }

    use super::compute_source_ranks;

    #[test]
    fn ranks_follow_declared_order() {
        assert_eq!(compute_source_ranks(3), vec![0, 1, 2]);
        assert!(compute_source_ranks(0).is_empty());
    }

    #[test]
    fn single_source_is_rank_zero() {
        assert_eq!(compute_source_ranks(1), vec![0]);
    }

    #[rstest::rstest]
    #[case::added(ComponentStatus::Added)]
    #[case::reconfiguring(ComponentStatus::Reconfiguring)]
    #[tokio::test]
    async fn stop_rejects_invalid_local_status(#[case] status: ComponentStatus) -> Result<()> {
        let core = crate::DrasiLib::builder()
            .with_query(
                crate::Query::cypher("invalid-stop")
                    .query("MATCH (n) RETURN n")
                    .auto_start(false)
                    .build(),
            )
            .build()
            .await?;
        let query = core
            .query_manager()
            .get_query_instance("invalid-stop")
            .await
            .map_err(anyhow::Error::msg)?;
        let query = query.as_any().downcast_ref::<DrasiQuery>().unwrap();
        query.base.set_status(status, None).await;

        let error = query.stop().await.unwrap_err();
        assert!(error.to_string().contains("Cannot stop query"));
        assert!(error.to_string().contains(&format!("{status:?}")));
        assert_eq!(query.status().await, status);
        assert_eq!(query.subscription_count().await, 0);
        Ok(())
    }

    #[rstest::rstest]
    #[case::stop_query(false)]
    #[case::terminal_shutdown(true)]
    #[tokio::test]
    async fn retained_subscription_does_not_block_bootstrap_stop(
        #[case] terminal_shutdown: bool,
    ) -> Result<()> {
        use crate::sources::tests::TestBootstrapMockSource;
        use std::time::Duration;
        use tokio::time::timeout;

        let (bootstrap_tx, bootstrap_rx) = tokio::sync::mpsc::channel(1);
        drop(bootstrap_tx);
        let core = crate::DrasiLib::builder()
            .with_source(TestBootstrapMockSource::new("source".into(), bootstrap_rx)?)
            .with_query(
                crate::Query::cypher("query")
                    .query("MATCH (n) RETURN n")
                    .from_source("source")
                    .with_dispatch_mode(crate::DispatchMode::Channel)
                    .with_dispatch_buffer_capacity(1)
                    .build(),
            )
            .build()
            .await?;
        core.start().await?;
        let instance = core
            .query_manager()
            .get_query_instance("query")
            .await
            .map_err(anyhow::Error::msg)?;
        let query = instance.as_any().downcast_ref::<DrasiQuery>().unwrap();
        let mut subscription =
            timeout(Duration::from_secs(2), query.subscribe("retained".into())).await??;
        let mut events = core.subscribe_all_component_events();
        core.stop_query("query").await?;
        crate::test_helpers::wait_for_component_status(
            &mut events,
            "query",
            ComponentStatus::Stopped,
            Duration::from_secs(2),
        )
        .await;

        let source = query
            .source_manager
            .get_source_instance("source")
            .await
            .unwrap();
        let source = source
            .as_any()
            .downcast_ref::<TestBootstrapMockSource>()
            .unwrap();
        let (bootstrap_tx, bootstrap_rx) = tokio::sync::mpsc::channel(1);
        source.set_bootstrap_receiver(bootstrap_rx).await;
        core.start_query("query").await?;
        drop(bootstrap_tx);

        // All workers must finish before stop, so aborting them cannot skip dispatch.
        timeout(Duration::from_secs(2), async {
            loop {
                let workers = query.bootstrap_abort_handles.read().await;
                if !workers.is_empty()
                    && workers.iter().all(tokio::task::AbortHandle::is_finished)
                    && query.base.dispatchers.try_write().is_err()
                {
                    break;
                }
                drop(workers);
                tokio::task::yield_now().await;
            }
        })
        .await?;
        assert_eq!(query.status().await, ComponentStatus::Starting);

        timeout(Duration::from_secs(2), async {
            if terminal_shutdown {
                core.shutdown().await
            } else {
                core.stop_query("query").await
            }
        })
        .await??;
        assert_eq!(query.status().await, ComponentStatus::Stopped);
        assert!(query.bootstrap_supervisor.read().await.is_none());
        let signal = subscription.receiver.recv().await?;
        assert_eq!(signal.metadata["control_signal"], "bootstrapStarted");
        core.shutdown().await?;
        Ok(())
    }
}

#[async_trait]
pub trait Query: Send + Sync {
    /// Start the query - subscribes to sources and begins processing events
    async fn start(&self) -> Result<()>;
    /// Stop the query and release its active subscriptions and processing tasks.
    ///
    /// Failed starts and processing errors can leave resources behind, so this
    /// must also clean up queries in `Error`. Calling this directly on an already
    /// stopped query is a no-op. In contrast, [`QueryManager::stop_query`] and
    /// [`crate::DrasiLib::stop_query`] reject an already stopped query through the
    /// component graph's command validation.
    async fn stop(&self) -> Result<()>;
    async fn status(&self) -> ComponentStatus;
    fn get_config(&self) -> &QueryConfig;
    fn as_any(&self) -> &dyn std::any::Any;

    /// Return the number of active subscription forwarder tasks (diagnostic/testing).
    async fn subscription_count(&self) -> usize {
        0
    }

    /// Subscribe to query results for reactions.
    ///
    /// Implementations that hydrate durable output must wait until the query is
    /// Running so the returned `as_of_sequence` is the persisted head, not 0.
    /// Head sample and receiver attach must be atomic with result publication.
    async fn subscribe(&self, reaction_id: String) -> Result<QuerySubscriptionResponse>;

    /// Fetch a snapshot of the live result set.
    ///
    /// Returns the current results (as an `im::HashMap` clone — O(1) via structural sharing)
    /// and the `as_of_sequence` reflecting the latest emission.
    ///
    /// Blocks until bootstrap completes. Returns `FetchError::TimedOut` if bootstrap
    /// does not complete within 5 minutes, or `FetchError::NotRunning` if the query
    /// terminates in a non-Running state.
    async fn fetch_snapshot(&self) -> Result<SnapshotResponse, FetchError>;

    /// Fetch outbox entries after the given sequence number.
    ///
    /// Returns `Ok(OutboxResponse)` if the requested position is still in the ring buffer,
    /// or `Err(FetchError::OutboxGap)` if it has been evicted.
    ///
    /// Blocks until bootstrap completes, with the same timeout/error semantics as
    /// `fetch_snapshot`.
    async fn fetch_outbox(&self, after_sequence: u64) -> Result<OutboxResponse, FetchError>;

    /// Output generation used to distinguish sequence numbers after a wipe/rebuild.
    ///
    /// Default: `0` (never rebuilt).
    async fn output_generation(&self) -> u64 {
        0
    }

    /// Get the query's output metrics (outbox health, sequence rate, snapshot tracking).
    ///
    /// Returns `None` for query implementations that don't support metrics.
    fn output_metrics(&self) -> Option<Arc<QueryOutputMetrics>> {
        None
    }

    /// Whether a durable reaction can safely resume from this query after a crash.
    ///
    /// Returns `true` when the query's outbox and snapshot do not survive process
    /// restart. A durable reaction (`Reaction::is_durable() == true`) must not
    /// subscribe to a volatile query: its checkpoint would be unrecoverable.
    ///
    /// `DrasiQuery` derives this from the query's storage backend (the same
    /// backend persists the index, outbox, and snapshot). Custom `Query`
    /// implementations that persist outbox/snapshot across restarts **must**
    /// override this to return `false`.
    ///
    /// Default is `true` (fail-safe), matching other defaulted `Query` capability
    /// methods: an undeclared implementation is treated as volatile rather than
    /// silently pairing a durable reaction with a non-durable query.
    fn is_volatile(&self) -> bool {
        true
    }

    /// Release the persistent index-backend handles this query retains, **without**
    /// deleting any on-disk data.
    ///
    /// Persistent backends (e.g. RocksDB, which holds a process-exclusive lock on its
    /// data directory) keep that resource pinned until every clone of their shared
    /// handle is dropped. A query retains some of those handles for its whole lifetime,
    /// so they are only freed when the whole `DrasiLib` is dropped. This method drops
    /// those in-memory handles so the backend can release its lock during a permanent
    /// shutdown, while leaving persisted state intact for a future reopen.
    ///
    /// Default: no-op — volatile/in-memory queries hold no such handles.
    async fn release_persistent_handles(&self) {}
}

/// Bootstrap phase tracking for each source
#[derive(Debug, Clone, PartialEq)]
enum BootstrapPhase {
    NotStarted,
    InProgress,
    Completed,
}

/// Convert query evaluation results into `ResultDiff`s, filtering out Noops.
///
/// Shared by `stage_durable_query_output` and `dispatch_query_results` so both
/// paths derive the same diff view from the raw evaluation contexts.
fn evaluation_contexts_to_diffs(results: &[QueryPartEvaluationContext]) -> Vec<ResultDiff> {
    results
        .iter()
        .filter_map(|ctx| match ctx {
            QueryPartEvaluationContext::Adding {
                after,
                row_signature,
            } => Some(ResultDiff::Add {
                data: convert_query_variables_to_json(after),
                row_signature: *row_signature,
            }),
            QueryPartEvaluationContext::Removing {
                before,
                row_signature,
            } => Some(ResultDiff::Delete {
                data: convert_query_variables_to_json(before),
                row_signature: *row_signature,
            }),
            QueryPartEvaluationContext::Updating {
                before,
                after,
                row_signature,
            } => {
                let after_json = convert_query_variables_to_json(after);
                Some(ResultDiff::Update {
                    data: after_json.clone(),
                    before: convert_query_variables_to_json(before),
                    after: after_json,
                    grouping_keys: None,
                    row_signature: *row_signature,
                })
            }
            // NOTE: When a group empties (last contributor removed), core emits
            // Aggregation { default_after: true, .. } with identity values (count:0,
            // sum:0, etc.) rather than Removing. Proper empty-group → Delete detection
            // requires core-level `is_at_identity()` on each accumulator (see PR #409).
            // Without that infrastructure, this conversion preserves current behavior:
            // the row stays in the result set with zeroed-out values.
            QueryPartEvaluationContext::Aggregation {
                before,
                after,
                row_signature,
                ..
            } => Some(ResultDiff::Aggregation {
                before: before.as_ref().map(convert_query_variables_to_json),
                after: convert_query_variables_to_json(after),
                row_signature: *row_signature,
            }),
            QueryPartEvaluationContext::Noop => None,
        })
        .collect()
}

fn output_persist_error(message: impl Into<String>) -> IndexError {
    IndexError::other(std::io::Error::new(
        std::io::ErrorKind::Other,
        message.into(),
    ))
}

/// Threads the durable `QueryResult` from the pre-commit hook to post-commit
/// dispatch so live delivery matches outbox replay.
struct StagedOutputSequence {
    inner: std::sync::Mutex<Option<QueryResult>>,
}

impl StagedOutputSequence {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: std::sync::Mutex::new(None),
        })
    }

    fn record(&self, result: Option<QueryResult>) -> Result<(), IndexError> {
        match self.inner.lock() {
            Ok(mut slot) => {
                *slot = result;
                Ok(())
            }
            Err(_) => Err(output_persist_error("staged output sequence slot poisoned")),
        }
    }

    fn take(&self) -> Option<QueryResult> {
        self.inner.lock().ok().and_then(|mut slot| slot.take())
    }
}

/// Stage result sequence, outbox, and live results into the active session.
///
/// Must run after index writes (and source checkpoint, when present) and before
/// `SessionControl::commit`. Volatile queries skip this: they have no outbox or
/// live-results writers, and their checkpoint store (if present) is the
/// in-memory fallback, which is not durable. Any failure aborts the outer
/// transaction.
#[allow(clippy::too_many_arguments)]
async fn stage_durable_query_output(
    diffs: &[ResultDiff],
    source_id: &str,
    query_id: &str,
    output_state: &RwLock<QueryOutputState>,
    outbox_writer: &Option<Arc<dyn OutboxWriter>>,
    live_results_writer: &Option<Arc<dyn LiveResultsWriter>>,
    checkpoint_store: &Option<Arc<dyn CheckpointStore>>,
    profiling: crate::profiling::ProfilingMetadata,
) -> Result<Option<QueryResult>, IndexError> {
    if diffs.is_empty() {
        return Ok(None);
    }
    // `checkpoint_store` is always populated (in-memory fallback for volatile
    // queries). Only persist when there is durable output I/O: outbox, live
    // results, or a persistent checkpoint store.
    let checkpoint_persistent = checkpoint_store
        .as_ref()
        .is_some_and(|store| store.is_persistent());
    if outbox_writer.is_none() && live_results_writer.is_none() && !checkpoint_persistent {
        return Ok(None);
    }

    let (next_seq, outbox_capacity) = {
        let state = output_state.read().await;
        (
            state.as_of_sequence().saturating_add(1),
            state.outbox_capacity(),
        )
    };
    let query_result = QueryResult::with_profiling(
        query_id.to_string(),
        next_seq,
        chrono::Utc::now(),
        diffs.to_vec(),
        {
            let mut meta = HashMap::new();
            meta.insert(
                "source_id".to_string(),
                serde_json::Value::String(source_id.to_string()),
            );
            meta.insert(
                "processed_by".to_string(),
                serde_json::Value::String("drasi-core".to_string()),
            );
            meta.insert(
                "result_count".to_string(),
                serde_json::Value::Number(diffs.len().into()),
            );
            meta
        },
        profiling,
    );

    if let Some(writer) = outbox_writer {
        // Named fields prevent omitted optional fields from shifting subsequent values.
        let data = rmp_serde::to_vec_named(&query_result).map_err(|e| {
            output_persist_error(format!(
                "Query '{query_id}' failed to serialize result seq={next_seq} for outbox: {e}"
            ))
        })?;
        let retain_from = next_seq
            .saturating_sub(outbox_capacity as u64)
            .saturating_add(1);
        writer
            .append_and_trim(query_id, next_seq, &data, retain_from)
            .await?;
    }

    if let Some(writer) = live_results_writer {
        let mut serialized_data: Vec<(u64, Option<Vec<u8>>)> = Vec::new();
        for diff in diffs {
            match diff {
                ResultDiff::Add {
                    data,
                    row_signature,
                }
                | ResultDiff::Update {
                    after: data,
                    row_signature,
                    ..
                }
                | ResultDiff::Aggregation {
                    after: data,
                    row_signature,
                    ..
                } => {
                    let serialized = rmp_serde::to_vec(data).map_err(|e| {
                        output_persist_error(format!(
                            "Query '{query_id}' failed to serialize live row (sig={row_signature}) for seq={next_seq}: {e}"
                        ))
                    })?;
                    serialized_data.push((*row_signature, Some(serialized)));
                }
                ResultDiff::Delete { row_signature, .. } => {
                    serialized_data.push((*row_signature, None));
                }
                ResultDiff::Noop => {}
            }
        }

        let row_mutations: Vec<RowMutation<'_>> = serialized_data
            .iter()
            .map(|(sig, data)| RowMutation {
                row_signature: *sig,
                data: data.as_deref(),
            })
            .collect();

        if !row_mutations.is_empty() {
            writer.apply_mutations(query_id, &row_mutations).await?;
        }
    }

    if let Some(store) = checkpoint_store {
        store.stage_result_sequence(query_id, next_seq).await?;
    }

    Ok(Some(query_result))
}

fn overlay_post_commit_profiling(
    result: &mut QueryResult,
    profiling: crate::profiling::ProfilingMetadata,
) {
    let staged = result
        .profiling
        .get_or_insert_with(crate::profiling::ProfilingMetadata::default);
    if staged.source_ns.is_none() {
        staged.source_ns = profiling.source_ns;
    }
    if staged.reactivator_start_ns.is_none() {
        staged.reactivator_start_ns = profiling.reactivator_start_ns;
    }
    if staged.reactivator_end_ns.is_none() {
        staged.reactivator_end_ns = profiling.reactivator_end_ns;
    }
    if staged.source_receive_ns.is_none() {
        staged.source_receive_ns = profiling.source_receive_ns;
    }
    if staged.source_send_ns.is_none() {
        staged.source_send_ns = profiling.source_send_ns;
    }
    if staged.query_receive_ns.is_none() {
        staged.query_receive_ns = profiling.query_receive_ns;
    }
    if staged.query_core_call_ns.is_none() {
        staged.query_core_call_ns = profiling.query_core_call_ns;
    }
    staged.query_core_return_ns = profiling
        .query_core_return_ns
        .or(staged.query_core_return_ns);
    staged.query_send_ns = profiling.query_send_ns.or(staged.query_send_ns);
}

/// Apply committed diffs to in-memory output state and dispatch to reactions.
///
/// Durable output must already have been staged and committed. This path does
/// not write durable state; outbox eviction is staged with the append.
#[allow(clippy::too_many_arguments)]
async fn dispatch_query_results(
    results: &[QueryPartEvaluationContext],
    source_id: &str,
    query_id: &str,
    output_state: &RwLock<QueryOutputState>,
    dispatchers: &RwLock<Vec<Box<dyn ChangeDispatcher<QueryResult> + Send + Sync>>>,
    profiling: crate::profiling::ProfilingMetadata,
    output_metrics: &Arc<QueryOutputMetrics>,
    staged_result: Option<QueryResult>,
) {
    let converted_results = if let Some(staged) = &staged_result {
        staged.results.clone()
    } else {
        evaluation_contexts_to_diffs(results)
    };
    if converted_results.is_empty() {
        return;
    }

    let arc_result = {
        let tx_start = std::time::Instant::now();
        let mut state = output_state.write().await;

        let result = if let Some(mut query_result) = staged_result {
            overlay_post_commit_profiling(&mut query_result, profiling);
            let sequence = query_result.sequence;
            state.apply_committed_sequence(sequence, &converted_results, query_result)
        } else {
            let result_count = converted_results.len();
            let query_result = QueryResult::with_profiling(
                query_id.to_string(),
                0,
                chrono::Utc::now(),
                converted_results.clone(),
                {
                    let mut meta = HashMap::new();
                    meta.insert(
                        "source_id".to_string(),
                        serde_json::Value::String(source_id.to_string()),
                    );
                    meta.insert(
                        "processed_by".to_string(),
                        serde_json::Value::String("drasi-core".to_string()),
                    );
                    meta.insert(
                        "result_count".to_string(),
                        serde_json::Value::Number(result_count.into()),
                    );
                    meta
                },
                profiling,
            );
            state.apply_diffs(&converted_results);
            state.advance_sequence_and_push(query_result)
        };

        let duration_ns = u64::try_from(tx_start.elapsed().as_nanos()).unwrap_or(u64::MAX);
        output_metrics.record_transaction_duration_ns(duration_ns);
        output_metrics.record_seq_advance();
        output_metrics.record_live_results_count(state.results_len());
        let earliest_seq = state.outbox_earliest_seq().unwrap_or(0);
        output_metrics.update_outbox(state.outbox_len(), earliest_seq, state.as_of_sequence());

        debug!(
            "Query '{query_id}' sending {} results to reactions (seq={})",
            result.results.len(),
            result.sequence
        );

        result
    };

    // Publish after releasing output_state so a full Channel backpressures
    // the query instead of deadlocking snapshot/outbox fetches or dropping
    // the tail. Subscribe still samples the head and attaches under that lock.
    let dispatcher_list = dispatchers.read().await;
    for dispatcher in dispatcher_list.iter() {
        if let Err(e) = dispatcher.dispatch_change(arc_result.clone()).await {
            debug!("Failed to dispatch result for query '{query_id}': {e}");
        }
    }
}

/// Durable stores used to hydrate and wipe query output.
struct DurableOutputStores {
    checkpoint_store: Arc<dyn CheckpointStore>,
    outbox_writer: Option<Arc<dyn OutboxWriter>>,
    live_results_writer: Option<Arc<dyn LiveResultsWriter>>,
}

async fn persist_bootstrap_boundary(
    query_id: &str,
    config_hash: u64,
    checkpoint_store: &Arc<dyn CheckpointStore>,
    session_control: &Option<Arc<dyn SessionControl>>,
    positions: &HashMap<String, bytes::Bytes>,
    output_state: &RwLock<QueryOutputState>,
    live_results_writer: &Option<Arc<dyn LiveResultsWriter>>,
) -> anyhow::Result<()> {
    let session = match session_control {
        Some(control) => Some(
            SessionGuard::begin(control.clone())
                .await
                .context("begin bootstrap handover")?,
        ),
        None => None,
    };
    for (source_id, position) in positions {
        checkpoint_store
            .stage_checkpoint(source_id, 0, Some(position))
            .await
            .with_context(|| {
                format!("stage bootstrap handover checkpoint for source '{source_id}'")
            })?;
    }
    if checkpoint_store.is_persistent() {
        let writer = live_results_writer
            .as_ref()
            .context("persistent bootstrap requires a live-results writer")?;
        let results = output_state.read().await.clone_results();
        let rows: Vec<_> = results
            .iter()
            .map(|(signature, value)| Ok((*signature, rmp_serde::to_vec(value)?)))
            .collect::<anyhow::Result<_>>()?;
        let mutations: Vec<_> = rows
            .iter()
            .map(|(signature, data)| RowMutation {
                row_signature: *signature,
                data: Some(data),
            })
            .collect();
        writer
            .apply_mutations(query_id, &mutations)
            .await
            .context("stage bootstrap snapshot")?;
        checkpoint_store
            .stage_result_sequence(query_id, 0)
            .await
            .context("stage bootstrap result sequence")?;
    }
    if let Some(session) = session {
        session
            .commit()
            .await
            .context("commit bootstrap handover")?;
    }
    if checkpoint_store.is_persistent() {
        checkpoint_store
            .write_config_hash(config_hash)
            .await
            .context("complete bootstrap recovery marker")?;
    }
    Ok(())
}

/// Config-hash value written before an AutoReset wipe so a crash mid-wipe is
/// visible on the next start (`stored_hash == !current_hash`).
fn output_reset_in_progress_hash(current_hash: u64) -> u64 {
    !current_hash
}

async fn persisted_output_generation(
    stores: &DurableOutputStores,
    query_id: &str,
) -> anyhow::Result<u64> {
    stores
        .checkpoint_store
        .read_output_generation(query_id)
        .await
        .with_context(|| format!("Query '{query_id}' failed to read output generation"))
        .map(|value| value.unwrap_or(0))
}

/// Planned generation bump. RAM is not mutated until durable wipe succeeds.
#[derive(Clone, Copy)]
struct OutputGenerationPlan {
    persisted: u64,
    next: u64,
}

async fn plan_output_generation(
    output_state: &RwLock<QueryOutputState>,
    stores: &DurableOutputStores,
    query_id: &str,
) -> anyhow::Result<OutputGenerationPlan> {
    let persisted = persisted_output_generation(stores, query_id).await?;
    let ram = output_state.read().await.generation();
    Ok(OutputGenerationPlan {
        persisted,
        next: next_output_generation(persisted, ram),
    })
}

async fn durable_output_is_dirty(
    query_id: &str,
    stores: &DurableOutputStores,
) -> anyhow::Result<bool> {
    let seq = stores
        .checkpoint_store
        .read_result_sequence(query_id)
        .await
        .with_context(|| format!("Query '{query_id}' failed to read result sequence"))?;
    if seq.unwrap_or(0) > 0 {
        return Ok(true);
    }
    if persisted_output_generation(stores, query_id).await? > 0 {
        return Ok(true);
    }
    if let Some(writer) = &stores.outbox_writer {
        if writer
            .read_latest_sequence(query_id)
            .await
            .with_context(|| format!("Query '{query_id}' failed to read outbox high-water"))?
            .is_some()
        {
            return Ok(true);
        }
    }
    if let Some(writer) = &stores.live_results_writer {
        let rows = writer
            .read_snapshot(query_id)
            .await
            .with_context(|| format!("Query '{query_id}' failed to read live results"))?;
        if !rows.is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Load durable live rows, outbox entries, and result sequence into in-memory
/// `QueryOutputState` before the query accepts subscriptions or processes events.
///
/// # Errors
/// Returns [`DurableOutputInconsistency`] if the durable outbox, live rows, and
/// stored result sequence are not mutually consistent (see
/// [`reconcile_durable_output`]), a payload cannot be deserialized, or a store
/// read fails. Callers must handle this per the query's recovery policy:
/// `ReadFailed` always fails start (never wipe); other variants fail under
/// Strict and wipe under AutoReset.
async fn load_durable_output(
    query_id: &str,
    stores: &DurableOutputStores,
    outbox_capacity: usize,
) -> Result<
    (
        im::HashMap<u64, serde_json::Value>,
        Vec<Arc<crate::channels::QueryResult>>,
        u64,
        u64,
    ),
    DurableOutputInconsistency,
> {
    let stored_sequence = stores
        .checkpoint_store
        .read_result_sequence(query_id)
        .await
        .map_err(|e| DurableOutputInconsistency::ReadFailed {
            message: format!("failed to read persisted result sequence: {e}"),
        })?;

    let stored_generation = stores
        .checkpoint_store
        .read_output_generation(query_id)
        .await
        .map_err(|e| DurableOutputInconsistency::ReadFailed {
            message: format!("failed to read persisted output generation: {e}"),
        })?
        .unwrap_or(0);

    let (raw_outbox, outbox_sequences) = if let Some(writer) = &stores.outbox_writer {
        let latest = writer.read_latest_sequence(query_id).await.map_err(|e| {
            DurableOutputInconsistency::ReadFailed {
                message: format!("failed to read durable outbox high-water: {e}"),
            }
        })?;
        let raw = if let Some(hwm) = latest {
            let after = hwm.saturating_sub(outbox_capacity as u64);
            writer.read_from(query_id, after).await.map_err(|e| {
                DurableOutputInconsistency::ReadFailed {
                    message: format!("failed to read durable outbox: {e}"),
                }
            })?
        } else {
            Vec::new()
        };
        // Reconcile against the durable HWM even if the ring only retains a tail.
        let mut sequences: Vec<u64> = raw.iter().map(|(sequence, _)| *sequence).collect();
        if let Some(hwm) = latest {
            if sequences.last().copied() != Some(hwm) {
                sequences.push(hwm);
            }
        }
        (raw, sequences)
    } else {
        (Vec::new(), Vec::new())
    };

    let (raw_live_rows, live_rows_readable) = if let Some(writer) = &stores.live_results_writer {
        let rows = writer.read_snapshot(query_id).await.map_err(|e| {
            DurableOutputInconsistency::ReadFailed {
                message: format!("failed to read persistent live results: {e}"),
            }
        })?;
        (rows, true)
    } else {
        // Persistent hydrate with no live-results store cannot prove the snapshot.
        (Vec::new(), false)
    };

    // Bootstrap commits its snapshot, result sequence zero, and handover
    // checkpoints together without an outbox entry. Events with no result
    // changes may then advance input checkpoints while output stays at zero.
    let completed_snapshot = if stored_sequence == Some(0) && outbox_sequences.is_empty() {
        let checkpoints = stores
            .checkpoint_store
            .read_all_checkpoints()
            .await
            .map_err(|e| DurableOutputInconsistency::ReadFailed {
                message: format!("failed to read bootstrap checkpoints: {e}"),
            })?;
        !checkpoints.is_empty()
            && checkpoints
                .values()
                .all(|checkpoint| checkpoint.sequence > 0 || checkpoint.source_position.is_some())
    } else {
        false
    };
    let as_of_sequence = if completed_snapshot {
        if !live_rows_readable {
            return Err(DurableOutputInconsistency::MissingLiveRows { stored_sequence: 0 });
        }
        0
    } else {
        reconcile_durable_output(
            stored_sequence,
            &outbox_sequences,
            raw_live_rows.len(),
            live_rows_readable,
        )?
    };

    let mut outbox_entries = Vec::with_capacity(raw_outbox.len());
    for (sequence, data) in raw_outbox {
        let mut result =
            rmp_serde::from_slice::<crate::channels::QueryResult>(&data).map_err(|e| {
                DurableOutputInconsistency::CorruptOutbox {
                    sequence,
                    message: e.to_string(),
                }
            })?;
        result.sequence = sequence;
        outbox_entries.push(Arc::new(result));
    }

    let mut results = im::HashMap::new();
    for (sig, data) in raw_live_rows {
        let value = rmp_serde::from_slice::<serde_json::Value>(&data).map_err(|e| {
            DurableOutputInconsistency::CorruptLiveRow {
                row_signature: sig,
                message: e.to_string(),
            }
        })?;
        results.insert(sig, value);
    }

    Ok((results, outbox_entries, as_of_sequence, stored_generation))
}

/// Clear durable outbox and live-results storage and reset the persisted
/// result sequence to 0. Called only under `RecoveryPolicy::AutoReset` when
/// durable output is found inconsistent at startup.
///
/// Sequence is reset first so a crash mid-wipe leaves `stored == 0` against
/// leftover live rows, which `reconcile_durable_output` rejects instead of
/// hydrating sequence 0 as a clean start.
async fn wipe_durable_output(
    query_id: &str,
    stores: &DurableOutputStores,
    generation: u64,
) -> anyhow::Result<()> {
    stores
        .checkpoint_store
        .write_result_sequence(query_id, 0)
        .await
        .with_context(|| format!("Query '{query_id}' failed to reset result sequence"))?;
    stores
        .checkpoint_store
        .write_output_generation(query_id, generation)
        .await
        .with_context(|| format!("Query '{query_id}' failed to persist output generation"))?;
    if let Some(writer) = &stores.outbox_writer {
        writer
            .clear(query_id)
            .await
            .with_context(|| format!("Query '{query_id}' failed to clear durable outbox"))?;
    }
    if let Some(writer) = &stores.live_results_writer {
        writer
            .clear(query_id)
            .await
            .with_context(|| format!("Query '{query_id}' failed to clear durable live results"))?;
    }
    Ok(())
}

/// Session and index handles needed to wipe graph state during AutoReset.
#[derive(Clone, Copy)]
struct PersistentIndexHandles<'a> {
    session_control: &'a Option<Arc<dyn SessionControl>>,
    element_index: &'a Option<Arc<dyn drasi_core::interface::ElementIndex>>,
    archive_index: &'a Option<Arc<dyn drasi_core::interface::ElementArchiveIndex>>,
    result_index: &'a Option<Arc<dyn drasi_core::interface::ResultIndex>>,
    future_queue: &'a Option<Arc<dyn drasi_core::interface::FutureQueue>>,
}

/// Wipe graph indexes and source checkpoints, retaining the reset marker
/// when bootstrap still needs to commit its replacement snapshot.
/// Used by config-hash mismatch and by AutoReset after output inconsistency.
async fn wipe_indexes_and_checkpoints(
    query_id: &str,
    current_hash: u64,
    bootstrap_pending: bool,
    checkpoint_store: &Arc<dyn CheckpointStore>,
    indexes: PersistentIndexHandles<'_>,
) -> anyhow::Result<()> {
    if let Some(sc) = indexes.session_control {
        sc.begin()
            .await
            .with_context(|| format!("Query '{query_id}' failed to begin session for rebuild"))?;
    }
    if let Err(ie) = clear_persistent_indexes(
        query_id,
        indexes.element_index,
        indexes.archive_index,
        indexes.result_index,
        indexes.future_queue,
    )
    .await
    {
        if let Some(sc) = indexes.session_control {
            let _ = sc.rollback();
        }
        return Err(ie).context(format!(
            "Query '{query_id}' failed to clear persistent indexes"
        ));
    }
    if let Some(sc) = indexes.session_control {
        sc.commit()
            .await
            .with_context(|| format!("Query '{query_id}' failed to commit index wipe"))?;
    }
    checkpoint_store
        .clear_checkpoints()
        .await
        .with_context(|| format!("Query '{query_id}' failed to clear checkpoints"))?;
    checkpoint_store
        .write_config_hash(if bootstrap_pending {
            output_reset_in_progress_hash(current_hash)
        } else {
            current_hash
        })
        .await
        .with_context(|| format!("Query '{query_id}' failed to write config hash after rebuild"))?;
    Ok(())
}

/// AutoReset after inconsistent durable output: mark reset-in-progress, wipe
/// output, then wipe indexes/checkpoints so a crash cannot hydrate empty
/// output against a stale graph.
async fn autoreset_rebuild_after_output_inconsistency(
    query_id: &str,
    current_hash: u64,
    bootstrap_pending: bool,
    plan: OutputGenerationPlan,
    output_state: &RwLock<QueryOutputState>,
    stores: &DurableOutputStores,
    indexes: PersistentIndexHandles<'_>,
) -> anyhow::Result<()> {
    stores
        .checkpoint_store
        .write_config_hash(output_reset_in_progress_hash(current_hash))
        .await
        .with_context(|| {
            format!("Query '{query_id}' failed to persist AutoReset in-progress marker")
        })?;
    wipe_durable_output(query_id, stores, plan.next).await?;
    // RAM reset only after durable output is gone. A failed marker write
    // must leave initialized state intact so a same-process retry hydrates.
    output_state
        .write()
        .await
        .reset_from_generation(plan.persisted);
    wipe_indexes_and_checkpoints(
        query_id,
        current_hash,
        bootstrap_pending,
        &stores.checkpoint_store,
        indexes,
    )
    .await
}

/// Like [`autoreset_rebuild_after_output_inconsistency`], but the caller already
/// holds the index session. Wipe output before indexes so a crash cannot
/// hydrate leftover live rows against an empty graph.
async fn rebuild_output_and_indexes_in_open_session(
    query_id: &str,
    current_hash: u64,
    bootstrap_pending: bool,
    plan: OutputGenerationPlan,
    output_state: &RwLock<QueryOutputState>,
    stores: &DurableOutputStores,
    indexes: PersistentIndexHandles<'_>,
) -> anyhow::Result<()> {
    stores
        .checkpoint_store
        .write_config_hash(output_reset_in_progress_hash(current_hash))
        .await
        .with_context(|| {
            format!("Query '{query_id}' failed to persist AutoReset in-progress marker")
        })?;
    wipe_durable_output(query_id, stores, plan.next).await?;
    output_state
        .write()
        .await
        .reset_from_generation(plan.persisted);
    if let Err(ie) = clear_persistent_indexes(
        query_id,
        indexes.element_index,
        indexes.archive_index,
        indexes.result_index,
        indexes.future_queue,
    )
    .await
    {
        return Err(ie).context(format!(
            "Query '{query_id}' failed to clear persistent indexes"
        ));
    }
    stores
        .checkpoint_store
        .clear_checkpoints()
        .await
        .with_context(|| format!("Query '{query_id}' failed to clear checkpoints"))?;
    stores
        .checkpoint_store
        .write_config_hash(if bootstrap_pending {
            output_reset_in_progress_hash(current_hash)
        } else {
            current_hash
        })
        .await
        .with_context(|| format!("Query '{query_id}' failed to write config hash after rebuild"))?;
    Ok(())
}

pub struct DrasiQuery {
    // DrasiLib instance ID for log routing isolation
    instance_id: String,
    // Use QueryBase for common functionality
    base: QueryBase,
    output_state: Arc<RwLock<QueryOutputState>>,
    // Pre-computed config hash for bootstrap APIs
    config_hash: u64,
    // Priority queue for ordered event processing
    priority_queue: PriorityQueue,
    // Reference to SourceManager for direct subscription
    source_manager: Arc<SourceManager>,
    // Track subscription tasks for cleanup
    subscription_tasks: Arc<RwLock<Vec<tokio::task::JoinHandle<()>>>>,
    // Abort bootstrap workers, then join their supervisor during stop.
    bootstrap_abort_handles: Arc<RwLock<Vec<tokio::task::AbortHandle>>>,
    bootstrap_supervisor: Arc<
        RwLock<
            Option<(
                tokio::sync::oneshot::Sender<()>,
                tokio::task::JoinHandle<()>,
            )>,
        >,
    >,
    // Track bootstrap state per source
    bootstrap_state: Arc<RwLock<HashMap<String, BootstrapPhase>>>,
    // IndexFactory for creating storage backend indexes
    index_factory: Arc<crate::indexes::IndexFactory>,
    // Middleware registry for query middleware
    middleware_registry: Arc<MiddlewareTypeRegistry>,
    // FutureQueueSource for temporal query support
    future_queue_source: Arc<RwLock<Option<Arc<FutureQueueSource>>>>,
    // Persisted checkpoint_store across stop/start cycles for checkpoint recovery
    checkpoint_store: Arc<RwLock<Option<Arc<dyn CheckpointStore>>>>,
    // Persistent outbox writer for reaction replay (from index backend)
    outbox_writer: Arc<RwLock<Option<Arc<dyn OutboxWriter>>>>,
    // Persistent live results writer for snapshot recovery (from index backend)
    live_results_writer: Arc<RwLock<Option<Arc<dyn LiveResultsWriter>>>>,
    // Configurable bootstrap timeout for fetch APIs
    bootstrap_timeout: std::time::Duration,
    // Resolved recovery policy: per-query → global default → Strict
    resolved_recovery_policy: crate::recovery::RecoveryPolicy,
    // Track which source IDs we subscribed to, for cleanup on teardown/release
    subscribed_source_ids: Arc<RwLock<Vec<String>>>,
    // Retain position handles across stop/start cycles so stopped persistent
    // queries remain visible in each source's min-watermark (preventing sibling
    // queries from pruning WAL events past this query's persisted checkpoint).
    // Cleared only on removal (`teardown_query`), reconfiguration, or failure.
    retained_position_handles: Arc<RwLock<HashMap<String, Arc<std::sync::atomic::AtomicU64>>>>,
    // Per-query output metrics (outbox, sequence, snapshot health)
    output_metrics: Arc<QueryOutputMetrics>,
}

impl DrasiQuery {
    pub fn new(
        instance_id: impl Into<String>,
        config: QueryConfig,
        source_manager: Arc<SourceManager>,
        index_factory: Arc<crate::indexes::IndexFactory>,
        middleware_registry: Arc<MiddlewareTypeRegistry>,
        default_recovery_policy: Option<crate::recovery::RecoveryPolicy>,
    ) -> Result<Self> {
        // Create priority queue with configured capacity (fallback to 10000 if not set)
        let priority_capacity = config.priority_queue_capacity.unwrap_or(10000);
        let priority_queue = PriorityQueue::new(priority_capacity);
        let outbox_capacity = config.outbox_capacity;
        let bootstrap_timeout = std::time::Duration::from_secs(config.bootstrap_timeout_secs);
        let config_hash = crate::queries::compute_config_hash(&config);

        // Resolve recovery policy: per-query → global default → Strict
        let resolved_recovery_policy = config
            .recovery_policy
            .or(default_recovery_policy)
            .unwrap_or_default();

        // Create QueryBase for common functionality
        let base = QueryBase::new(config).context("Failed to create QueryBase")?;

        Ok(Self {
            instance_id: instance_id.into(),
            base,
            output_state: Arc::new(RwLock::new(QueryOutputState::new(outbox_capacity))),
            config_hash,
            priority_queue,
            source_manager,
            subscription_tasks: Arc::new(RwLock::new(Vec::new())),
            bootstrap_abort_handles: Arc::new(RwLock::new(Vec::new())),
            bootstrap_supervisor: Arc::new(RwLock::new(None)),
            bootstrap_state: Arc::new(RwLock::new(HashMap::new())),
            index_factory,
            middleware_registry,
            future_queue_source: Arc::new(RwLock::new(None)),
            checkpoint_store: Arc::new(RwLock::new(None)),
            outbox_writer: Arc::new(RwLock::new(None)),
            live_results_writer: Arc::new(RwLock::new(None)),
            bootstrap_timeout,
            resolved_recovery_policy,
            subscribed_source_ids: Arc::new(RwLock::new(Vec::new())),
            retained_position_handles: Arc::new(RwLock::new(HashMap::new())),
            output_metrics: Arc::new(QueryOutputMetrics::new()),
        })
    }

    /// Initialize the query with runtime context.
    ///
    /// Wires the status handle to the component graph, following the same
    /// pattern as Source and Reaction initialization.
    pub async fn initialize(&self, context: crate::context::QueryRuntimeContext) {
        self.base.initialize(context).await;
    }

    pub async fn get_current_results(&self) -> Vec<serde_json::Value> {
        self.output_state.read().await.get_results_as_vec()
    }

    /// Wait until the query has finished bootstrapping (status is no longer `Starting`).
    ///
    /// Returns `Ok(())` if the query reaches `Running` status.
    /// Returns `Err(FetchError::NotRunning)` if it reaches a terminal non-Running state.
    /// Returns `Err(FetchError::TimedOut)` if bootstrap doesn't complete within the
    /// configured `bootstrap_timeout_secs`.
    async fn wait_until_running(&self) -> Result<(), FetchError> {
        let mut status_rx = self.base.status_handle().subscribe_status();

        // Check current value first (avoids waiting if already transitioned)
        let current = *status_rx.borrow_and_update();
        match current {
            ComponentStatus::Running => return Ok(()),
            ComponentStatus::Starting => {} // need to wait
            other => return Err(FetchError::NotRunning { status: other }),
        }

        // Wait for a non-Starting status, with timeout
        let result = tokio::time::timeout(
            self.bootstrap_timeout,
            status_rx.wait_for(|s| *s != ComponentStatus::Starting),
        )
        .await;

        match result {
            Ok(Ok(status_ref)) => {
                let status = *status_ref;
                if status == ComponentStatus::Running {
                    Ok(())
                } else {
                    Err(FetchError::NotRunning { status })
                }
            }
            Ok(Err(_)) => {
                // Watch channel closed — sender dropped, treat as not running
                Err(FetchError::NotRunning {
                    status: ComponentStatus::Stopped,
                })
            }
            Err(_) => Err(FetchError::TimedOut),
        }
    }
}

#[cfg(test)]
impl DrasiQuery {
    /// Count active subscription forwarder tasks (testing helper)
    pub async fn subscription_task_count(&self) -> usize {
        self.subscription_tasks.read().await.len()
    }

    /// Access the checkpoint store (for internal/test use only).
    #[doc(hidden)]
    pub async fn get_checkpoint_store(&self) -> Option<Arc<dyn CheckpointStore>> {
        self.checkpoint_store.read().await.clone()
    }
}

/// Clear all persistent indexes on config hash mismatch or hash read failure.
///
/// Called to remove stale element/archive/result/future data so that
/// the subsequent bootstrap runs against a clean state.
async fn clear_persistent_indexes(
    query_id: &str,
    element_index: &Option<Arc<dyn drasi_core::interface::ElementIndex>>,
    archive_index: &Option<Arc<dyn drasi_core::interface::ElementArchiveIndex>>,
    result_index: &Option<Arc<dyn drasi_core::interface::ResultIndex>>,
    future_queue: &Option<Arc<dyn drasi_core::interface::FutureQueue>>,
) -> anyhow::Result<()> {
    use drasi_core::interface::IndexError;

    if let Some(ei) = element_index {
        match ei.clear().await {
            Ok(()) | Err(IndexError::NotSupported) => {}
            Err(e) => {
                return Err(anyhow::anyhow!(
                    "Query '{query_id}' failed to clear element index"
                ))
                .context(format!("{e:?}"));
            }
        }
    }
    if let Some(ai) = archive_index {
        match ai.clear().await {
            Ok(()) | Err(IndexError::NotSupported) => {}
            Err(e) => {
                return Err(anyhow::anyhow!(
                    "Query '{query_id}' failed to clear archive index"
                ))
                .context(format!("{e:?}"));
            }
        }
    }
    if let Some(ri) = result_index {
        match ri.clear().await {
            Ok(()) | Err(IndexError::NotSupported) => {}
            Err(e) => {
                return Err(anyhow::anyhow!(
                    "Query '{query_id}' failed to clear result index"
                ))
                .context(format!("{e:?}"));
            }
        }
    }
    if let Some(fq) = future_queue {
        match fq.clear().await {
            Ok(()) | Err(IndexError::NotSupported) => {}
            Err(e) => {
                return Err(anyhow::anyhow!(
                    "Query '{query_id}' failed to clear future queue"
                ))
                .context(format!("{e:?}"));
            }
        }
    }
    Ok(())
}

#[async_trait]
impl Query for DrasiQuery {
    async fn start(&self) -> Result<()> {
        log_component_start("Query", &self.base.config.id);

        self.bootstrap_state.write().await.clear();

        // Set Starting on the local status handle. The manager has already validated
        // and applied the Starting transition on the graph via validate_and_transition().
        // This local update is needed because internal query logic (e.g., the bootstrap
        // completion check at line ~983) reads the handle's local status to decide
        // whether to transition to Running.
        //
        // INVARIANT: The graph must already be in Starting state before this point.
        // The idempotency check in update_status_with_message() ensures the duplicate
        // Starting update sent via mpsc is safely ignored.
        debug_assert!(
            matches!(
                self.base.status_handle().get_status().await,
                ComponentStatus::Stopped | ComponentStatus::Error | ComponentStatus::Starting
            ),
            "DrasiQuery::start() called but local handle is not in expected pre-start state"
        );
        self.base
            .set_status(
                ComponentStatus::Starting,
                Some("Starting query".to_string()),
            )
            .await;

        // Build and initialize the actual Drasi ContinuousQuery
        let query_str = self.base.config.query.clone();

        // Create a parser and function registry based on the query language
        let config = Arc::new(DefaultQueryConfig);
        let (parser, function_registry): (Arc<dyn QueryParser>, Arc<FunctionRegistry>) =
            match self.base.config.query_language {
                QueryLanguage::Cypher => {
                    debug!(
                        "Query '{}' using Cypher parser and function set",
                        self.base.config.id
                    );
                    (
                        Arc::new(CypherParser::new(config)),
                        Arc::new(FunctionRegistry::new()).with_cypher_function_set(),
                    )
                }
                QueryLanguage::GQL => {
                    debug!(
                        "Query '{}' using GQL parser and function set",
                        self.base.config.id
                    );
                    (
                        Arc::new(GQLParser::new(config)),
                        Arc::new(FunctionRegistry::new()).with_gql_function_set(),
                    )
                }
            };

        let mut builder =
            QueryBuilder::new(&query_str, parser).with_function_registry(function_registry);

        // Configure middleware registry and middleware
        builder = builder.with_middleware_registry(self.middleware_registry.clone());

        // Add all middleware configurations from config
        for mw in &self.base.config.middleware {
            builder = builder.with_source_middleware(Arc::new(mw.clone()));
        }

        // Configure source pipelines for all subscriptions
        for sub in &self.base.config.sources {
            builder = builder.with_source_pipeline(&sub.source_id, &sub.pipeline);
        }

        // Add joins if configured
        if let Some(joins) = &self.base.config.joins {
            debug!(
                "Query '{}' has {} configured joins",
                self.base.config.id,
                joins.len()
            );
            let drasi_joins: Vec<drasi_core::models::QueryJoin> =
                joins.iter().cloned().map(|j| j.into()).collect();
            builder = builder.with_joins(drasi_joins);
        }

        // Build indexes - either from configured backend or default in-memory.
        // Keep a reference to the checkpoint_store for persistence.
        // Reuse the persisted checkpoint_store across stop/start cycles so that
        // in-memory checkpoints survive restarts within the same process lifetime.
        let checkpoint_store: Arc<dyn CheckpointStore>;
        // Keep index references for potential clearing on config hash mismatch.
        let element_index: Option<Arc<dyn drasi_core::interface::ElementIndex>>;
        let archive_index: Option<Arc<dyn drasi_core::interface::ElementArchiveIndex>>;
        let result_index: Option<Arc<dyn drasi_core::interface::ResultIndex>>;
        let future_queue: Option<Arc<dyn drasi_core::interface::FutureQueue>>;
        let session_control: Option<Arc<dyn drasi_core::interface::SessionControl>>;

        if let Some(backend_ref) = self
            .base
            .config
            .storage_backend
            .as_ref()
            .or_else(|| self.index_factory.default_backend())
        {
            debug!(
                "Query '{}' using storage backend: {:?}",
                self.base.config.id, backend_ref
            );
            let index_factory = self.index_factory.clone();

            // Drop the previous checkpoint store handle before re-opening.
            // For backends like RocksDB that hold an exclusive lock on the
            // data directory, the old handle must be released before we can
            // open a new one.  Checkpoint data is already persisted on disk.
            *self.checkpoint_store.write().await = None;
            *self.outbox_writer.write().await = None;
            *self.live_results_writer.write().await = None;

            let created = index_factory
                .build(backend_ref, &self.base.config.id)
                .await
                .context("Failed to build indexes")?;

            // Use backend-provided checkpoint store, or create in-memory fallback
            checkpoint_store = match created.checkpoint_store {
                Some(store) => store,
                None => {
                    // Backend didn't provide one; reuse persisted or create new
                    let existing = self.checkpoint_store.read().await.clone();
                    existing.unwrap_or_else(|| Arc::new(InMemoryCheckpointStore::new()))
                }
            };

            // Store persistent writers if provided by the backend
            *self.outbox_writer.write().await = created.outbox_writer;
            *self.live_results_writer.write().await = created.live_results_writer;
            // Hold references for potential clearing before passing to builder
            element_index = Some(created.set.element_index.clone());
            archive_index = Some(created.set.archive_index.clone());
            result_index = Some(created.set.result_index.clone());
            future_queue = Some(created.set.future_queue.clone());
            session_control = Some(created.set.session_control.clone());

            builder = builder
                .with_element_index(created.set.element_index)
                .with_archive_index(created.set.archive_index)
                .with_result_index(created.set.result_index)
                .with_future_queue(created.set.future_queue)
                .with_session_control(created.set.session_control);
        } else {
            debug!(
                "Query '{}' using default in-memory indexes",
                self.base.config.id
            );
            // Reuse persisted checkpoint_store if available (e.g., after stop/restart)
            let existing = self.checkpoint_store.read().await.clone();
            checkpoint_store = existing.unwrap_or_else(|| Arc::new(InMemoryCheckpointStore::new()));
            element_index = None;
            archive_index = None;
            result_index = None;
            future_queue = None;
            session_control = None;
        };

        // Persist the checkpoint_store for future stop/start cycles
        *self.checkpoint_store.write().await = Some(checkpoint_store.clone());

        let continuous_query = match builder.try_build().await {
            Ok(query) => query,
            Err(e) => {
                error!("Failed to build query '{}': {}", self.base.config.id, e);
                self.base
                    .set_status(
                        ComponentStatus::Error,
                        Some(format!("Failed to build query: {e}")),
                    )
                    .await;

                return Err(anyhow::anyhow!("Failed to build query: {e}"));
            }
        };

        // Extract labels from the query for bootstrap
        let labels = match crate::queries::LabelExtractor::extract_labels(
            &query_str,
            &self.base.config.query_language,
        ) {
            Ok(labels) => labels,
            Err(e) => {
                warn!("Failed to extract labels from query '{}': {}. Bootstrap will request all data.",
                    self.base.config.id, e);
                crate::queries::QueryLabels {
                    node_labels: vec![],
                    relation_labels: vec![],
                }
            }
        };

        // Build subscription settings for each source
        let subscription_settings =
            match crate::queries::SubscriptionSettingsBuilder::build_subscription_settings(
                &self.base.config,
                &labels,
            ) {
                Ok(settings) => settings,
                Err(e) => {
                    error!(
                        "Failed to build subscription settings for query '{}': {}",
                        self.base.config.id, e
                    );
                    self.base
                        .set_status(
                            ComponentStatus::Error,
                            Some(format!("Failed to build subscription settings: {e}")),
                        )
                        .await;

                    return Err(anyhow::anyhow!(
                        "Failed to build subscription settings: {e}"
                    ));
                }
            };

        // Read the last checkpoints and propagate source_position to subscription settings
        // so sources can resume from where they left off.
        //
        // Only propagate checkpoint recovery when the checkpoint store is persistent.
        // Volatile (in-memory) stores don't survive restarts, and their paired element
        // indexes rebuild fresh on each start — bootstrap must run to populate the
        // graph state. Skipping bootstrap against an empty graph would produce
        // incorrect results.
        let mut subscription_settings = subscription_settings;
        let has_persistent_backend = checkpoint_store.is_persistent();
        let mut hydrate_output = false;
        let mut checkpoint_sequences_per_source: std::collections::HashMap<String, u64> =
            std::collections::HashMap::new();
        if has_persistent_backend {
            // Config hash check: detect query configuration changes that require
            // a full re-bootstrap. If the stored hash doesn't match the current
            // config, all checkpoints are cleared so sources bootstrap from scratch.
            //
            // Checkpoint operations require an active session for transactional
            // backends (e.g., RocksDB). Wrap read/write/clear calls in begin/commit.
            let current_hash = super::compute_config_hash(&self.base.config);

            let startup_session = match &session_control {
                Some(sc) => Some(
                    SessionGuard::begin(sc.clone())
                        .await
                        .context("Failed to begin session for config hash check")?,
                ),
                None => None,
            };

            let stores = DurableOutputStores {
                checkpoint_store: checkpoint_store.clone(),
                outbox_writer: self.outbox_writer.read().await.clone(),
                live_results_writer: self.live_results_writer.read().await.clone(),
            };
            let index_handles = PersistentIndexHandles {
                session_control: &session_control,
                element_index: &element_index,
                archive_index: &archive_index,
                result_index: &result_index,
                future_queue: &future_queue,
            };

            let bootstrap_result_sequence = checkpoint_store
                .read_result_sequence(&self.base.config.id)
                .await
                .context("Failed to read durable output boundary; refusing to reset")?;
            let stored_config_hash = checkpoint_store.read_config_hash().await;
            if self.base.config.enable_bootstrap {
                if let Err(e) = &stored_config_hash {
                    anyhow::bail!("Failed to read config hash before bootstrap recovery; refusing to reset: {e}");
                }
            }
            let bootstrap_problem = if self.base.config.enable_bootstrap
                && matches!(stored_config_hash, Ok(Some(hash))
                    if (hash == current_hash && bootstrap_result_sequence.is_none())
                        || hash == output_reset_in_progress_hash(current_hash))
            {
                Some("incomplete durable bootstrap or legacy bootstrap without a committed output boundary")
            } else {
                None
            };
            let config_matches = match (bootstrap_problem, stored_config_hash) {
                (Some(problem), _) => match self.resolved_recovery_policy {
                    crate::recovery::RecoveryPolicy::Strict => {
                        let message = format!(
                            "Query '{}' {problem}; refusing to start under Strict recovery policy",
                            self.base.config.id
                        );
                        self.base
                            .set_status(ComponentStatus::Error, Some(message.clone()))
                            .await;
                        anyhow::bail!(message);
                    }
                    crate::recovery::RecoveryPolicy::AutoReset => {
                        warn!("Query '{}' {problem}; AutoReset: clearing output, indexes and checkpoints before rebootstrap", self.base.config.id);
                        let plan = plan_output_generation(
                            &self.output_state,
                            &stores,
                            &self.base.config.id,
                        )
                        .await?;
                        rebuild_output_and_indexes_in_open_session(
                            &self.base.config.id,
                            current_hash,
                            self.base.config.enable_bootstrap,
                            plan,
                            &self.output_state,
                            &stores,
                            index_handles,
                        )
                        .await?;
                        false
                    }
                },
                (None, Ok(Some(stored_hash))) if stored_hash == current_hash => {
                    debug!(
                        "Query '{}' config hash matches stored hash ({current_hash}), resuming",
                        self.base.config.id
                    );
                    true
                }
                (None, Ok(Some(stored_hash)))
                    if stored_hash == output_reset_in_progress_hash(current_hash) =>
                {
                    info!(
                        "Query '{}' found incomplete AutoReset marker, finishing output and index wipe",
                        self.base.config.id
                    );
                    let plan = match plan_output_generation(
                        &self.output_state,
                        &stores,
                        &self.base.config.id,
                    )
                    .await
                    {
                        Ok(plan) => plan,
                        Err(e) => {
                            let msg = format!(
                                "Query '{}' failed to read output generation while finishing AutoReset: {e}",
                                self.base.config.id
                            );
                            error!("{msg}");
                            self.base
                                .set_status(ComponentStatus::Error, Some(msg.clone()))
                                .await;
                            return Err(anyhow::anyhow!(msg));
                        }
                    };
                    if let Err(e) = rebuild_output_and_indexes_in_open_session(
                        &self.base.config.id,
                        current_hash,
                        self.base.config.enable_bootstrap,
                        plan,
                        &self.output_state,
                        &stores,
                        index_handles,
                    )
                    .await
                    {
                        let msg = format!(
                            "Query '{}' failed to finish AutoReset rebuild: {e}",
                            self.base.config.id
                        );
                        error!("{msg}");
                        self.base
                            .set_status(ComponentStatus::Error, Some(msg.clone()))
                            .await;
                        return Err(anyhow::anyhow!(msg));
                    }
                    false
                }
                (None, Ok(Some(stored_hash))) => {
                    info!(
                        "Query '{}' config hash changed ({stored_hash} -> {current_hash}), clearing all persistent state for full bootstrap",
                        self.base.config.id
                    );
                    let plan = match plan_output_generation(
                        &self.output_state,
                        &stores,
                        &self.base.config.id,
                    )
                    .await
                    {
                        Ok(plan) => plan,
                        Err(e) => {
                            let msg = format!(
                                "Query '{}' failed to read output generation on config change: {e}",
                                self.base.config.id
                            );
                            error!("{msg}");
                            self.base
                                .set_status(ComponentStatus::Error, Some(msg.clone()))
                                .await;
                            return Err(anyhow::anyhow!(msg));
                        }
                    };
                    if let Err(e) = rebuild_output_and_indexes_in_open_session(
                        &self.base.config.id,
                        current_hash,
                        self.base.config.enable_bootstrap,
                        plan,
                        &self.output_state,
                        &stores,
                        index_handles,
                    )
                    .await
                    {
                        let msg = format!(
                            "Query '{}' failed to rebuild persistent state on config change: {e}",
                            self.base.config.id
                        );
                        error!("{msg}");
                        self.base
                            .set_status(ComponentStatus::Error, Some(msg.clone()))
                            .await;
                        return Err(anyhow::anyhow!(msg));
                    }
                    false
                }
                (None, Ok(None)) => {
                    info!(
                        "Query '{}' no stored config hash (first run), writing hash {current_hash}",
                        self.base.config.id
                    );
                    let dirty = match durable_output_is_dirty(&self.base.config.id, &stores).await {
                        Ok(dirty) => dirty,
                        Err(e) => {
                            let msg = format!(
                                "Query '{}' failed to inspect durable output on first run: {e}",
                                self.base.config.id
                            );
                            error!("{msg}");
                            self.base
                                .set_status(ComponentStatus::Error, Some(msg.clone()))
                                .await;
                            return Err(anyhow::anyhow!(msg));
                        }
                    };
                    if dirty {
                        warn!(
                            "Query '{}' first run found leftover durable output; wiping before bootstrap",
                            self.base.config.id
                        );
                        let plan = match plan_output_generation(
                            &self.output_state,
                            &stores,
                            &self.base.config.id,
                        )
                        .await
                        {
                            Ok(plan) => plan,
                            Err(e) => {
                                let msg = format!(
                                    "Query '{}' failed to read output generation on first run: {e}",
                                    self.base.config.id
                                );
                                error!("{msg}");
                                self.base
                                    .set_status(ComponentStatus::Error, Some(msg.clone()))
                                    .await;
                                return Err(anyhow::anyhow!(msg));
                            }
                        };
                        if let Err(e) = rebuild_output_and_indexes_in_open_session(
                            &self.base.config.id,
                            current_hash,
                            self.base.config.enable_bootstrap,
                            plan,
                            &self.output_state,
                            &stores,
                            index_handles,
                        )
                        .await
                        {
                            let msg = format!(
                                "Query '{}' failed to wipe leftover durable output on first run: {e}",
                                self.base.config.id
                            );
                            error!("{msg}");
                            self.base
                                .set_status(ComponentStatus::Error, Some(msg.clone()))
                                .await;
                            return Err(anyhow::anyhow!(msg));
                        }
                    } else {
                        if let Err(ie) = clear_persistent_indexes(
                            &self.base.config.id,
                            &element_index,
                            &archive_index,
                            &result_index,
                            &future_queue,
                        )
                        .await
                        {
                            let msg = format!(
                                "Query '{}' failed to clear persistent indexes on first run: {ie}",
                                self.base.config.id
                            );
                            error!("{msg}");
                            self.base
                                .set_status(ComponentStatus::Error, Some(msg.clone()))
                                .await;
                            return Err(anyhow::anyhow!(msg));
                        }
                        if let Err(e) = checkpoint_store.write_config_hash(current_hash).await {
                            let msg = format!(
                                "Query '{}' failed to write config hash: {e}",
                                self.base.config.id
                            );
                            error!("{msg}");
                            self.base
                                .set_status(ComponentStatus::Error, Some(msg.clone()))
                                .await;
                            return Err(anyhow::anyhow!(msg));
                        }
                    }
                    false
                }
                (None, Err(e)) => {
                    warn!(
                        "Query '{}' failed to read config hash, clearing persistent state and starting fresh: {e}",
                        self.base.config.id
                    );
                    let plan = match plan_output_generation(
                        &self.output_state,
                        &stores,
                        &self.base.config.id,
                    )
                    .await
                    {
                        Ok(plan) => plan,
                        Err(ge) => {
                            let msg = format!(
                                "Query '{}' failed to read output generation after config hash read failure: {ge}",
                                self.base.config.id
                            );
                            error!("{msg}");
                            self.base
                                .set_status(ComponentStatus::Error, Some(msg.clone()))
                                .await;
                            return Err(anyhow::anyhow!(msg));
                        }
                    };
                    if let Err(re) = rebuild_output_and_indexes_in_open_session(
                        &self.base.config.id,
                        current_hash,
                        self.base.config.enable_bootstrap,
                        plan,
                        &self.output_state,
                        &stores,
                        index_handles,
                    )
                    .await
                    {
                        let msg = format!(
                            "Query '{}' failed to rebuild persistent state after config hash read failure: {re}",
                            self.base.config.id
                        );
                        error!("{msg}");
                        self.base
                            .set_status(ComponentStatus::Error, Some(msg.clone()))
                            .await;
                        return Err(anyhow::anyhow!(msg));
                    }
                    false
                }
            };

            // Only hydrate and resume checkpoints when the config hash matched.
            // A mismatch (or first run) starts at sequence 0 against empty output.
            hydrate_output = config_matches;

            // Only read checkpoints if the config hash matched — otherwise we
            // cleared them above and a full bootstrap will run.
            if config_matches {
                match checkpoint_store.read_all_checkpoints().await {
                    Ok(checkpoints) => {
                        for settings in &mut subscription_settings {
                            if let Some(cp) = checkpoints.get(&settings.source_id) {
                                checkpoint_sequences_per_source
                                    .insert(settings.source_id.clone(), cp.sequence);
                                settings.request_position_handle = true;
                                settings.resume_sequence = Some(cp.sequence);
                                if let Some(pos) = &cp.source_position {
                                    settings.resume_from = Some(pos.clone());
                                }
                                debug!(
                                    "Query '{}' resuming source '{}' from checkpoint: seq={}",
                                    self.base.config.id, settings.source_id, cp.sequence
                                );
                            } else if !settings.enable_bootstrap
                                || bootstrap_result_sequence.is_some()
                            {
                                // Streaming-only query: no checkpoint means replay
                                // WAL from seq 0. Bootstrap-enabled queries stay
                                // on the bootstrap path so an unfinished first
                                // snapshot is not skipped.
                                settings.resume_sequence = Some(0);
                            }
                        }
                    }
                    Err(e) => {
                        if self.base.config.enable_bootstrap {
                            anyhow::bail!("Failed to read bootstrap checkpoints; refusing to process against existing indexes: {e}");
                        }
                        warn!(
                            "Query '{}' failed to read checkpoints, starting fresh: {e}",
                            self.base.config.id
                        );
                    }
                }
            }

            // For persistent queries, always request position handles so sources
            // can track the query's durable progress for min-watermark advancement,
            // even on first run before any checkpoints exist.
            for settings in &mut subscription_settings {
                settings.request_position_handle = true;
            }

            // Commit the startup session used for config hash + checkpoint reads/writes.
            if let Some(session) = startup_session {
                session
                    .commit()
                    .await
                    .context("Failed to commit startup session")?;
            }
        }

        // Hydrate in-memory QueryOutputState from durable storage BEFORE
        // subscriptions or reactions run. After this, fetch_snapshot/fetch_outbox
        // are memory-served; disk is write-only except this startup path.
        if hydrate_output {
            let (already_initialized, outbox_capacity) = {
                let state = self.output_state.read().await;
                (state.initialized(), state.outbox_capacity())
            };
            if already_initialized {
                // Same-process stop/start retains in-memory output, including a
                // seq-0 snapshot populated by bootstrap. A new process constructs
                // an uninitialized QueryOutputState and takes the hydrate path.
                debug!(
                    "Query '{}' skipping durable hydrate; in-memory output already initialized (seq={})",
                    self.base.config.id,
                    self.output_state.read().await.as_of_sequence()
                );
            } else {
                let stores = DurableOutputStores {
                    checkpoint_store: checkpoint_store.clone(),
                    outbox_writer: self.outbox_writer.read().await.clone(),
                    live_results_writer: self.live_results_writer.read().await.clone(),
                };
                match load_durable_output(&self.base.config.id, &stores, outbox_capacity).await {
                    Ok((results, outbox, as_of_sequence, generation)) => {
                        let mut state = self.output_state.write().await;
                        state.hydrate(results, outbox, as_of_sequence, generation);
                        let earliest = state.outbox_earliest_seq().unwrap_or(0);
                        self.output_metrics
                            .record_live_results_count(state.results_len());
                        self.output_metrics.update_outbox(
                            state.outbox_len(),
                            earliest,
                            state.as_of_sequence(),
                        );
                        info!(
                            "Query '{}' hydrated output state from durable storage: seq={}, live_rows={}, outbox={}",
                            self.base.config.id,
                            state.as_of_sequence(),
                            state.results_len(),
                            state.outbox_len()
                        );
                    }
                    Err(inconsistency) if inconsistency.is_transient_read() => {
                        let msg = format!(
                            "Query '{}' failed to read durable output: {inconsistency}. \
                             Refusing to start (transient read errors never wipe).",
                            self.base.config.id
                        );
                        error!("{msg}");
                        self.base
                            .set_status(ComponentStatus::Error, Some(msg.clone()))
                            .await;
                        return Err(anyhow::anyhow!(msg));
                    }
                    Err(inconsistency) => match self.resolved_recovery_policy {
                        crate::recovery::RecoveryPolicy::Strict => {
                            let msg = format!(
                                "Query '{}' durable output is inconsistent: {inconsistency}. \
                                 Refusing to start under Strict recovery policy.",
                                self.base.config.id
                            );
                            error!("{msg}");
                            self.base
                                .set_status(ComponentStatus::Error, Some(msg.clone()))
                                .await;
                            return Err(anyhow::anyhow!(msg));
                        }
                        crate::recovery::RecoveryPolicy::AutoReset => {
                            warn!(
                                "Query '{}' durable output is inconsistent: {inconsistency}. \
                                 AutoReset: wiping query output, indexes, and checkpoints, then rebuilding.",
                                self.base.config.id
                            );
                            let current_hash = super::compute_config_hash(&self.base.config);
                            let plan = match plan_output_generation(
                                &self.output_state,
                                &stores,
                                &self.base.config.id,
                            )
                            .await
                            {
                                Ok(plan) => plan,
                                Err(e) => {
                                    let msg = format!(
                                        "Query '{}' failed to read output generation before AutoReset: {e}",
                                        self.base.config.id
                                    );
                                    error!("{msg}");
                                    self.base
                                        .set_status(ComponentStatus::Error, Some(msg.clone()))
                                        .await;
                                    return Err(anyhow::anyhow!(msg));
                                }
                            };
                            if let Err(e) = autoreset_rebuild_after_output_inconsistency(
                                &self.base.config.id,
                                current_hash,
                                self.base.config.enable_bootstrap,
                                plan,
                                &self.output_state,
                                &stores,
                                PersistentIndexHandles {
                                    session_control: &session_control,
                                    element_index: &element_index,
                                    archive_index: &archive_index,
                                    result_index: &result_index,
                                    future_queue: &future_queue,
                                },
                            )
                            .await
                            {
                                let msg = format!(
                                    "Query '{}' AutoReset failed to rebuild after inconsistent output: {e}",
                                    self.base.config.id
                                );
                                error!("{msg}");
                                self.base
                                    .set_status(ComponentStatus::Error, Some(msg.clone()))
                                    .await;
                                return Err(anyhow::anyhow!(msg));
                            }

                            hydrate_output = false;
                            checkpoint_sequences_per_source.clear();
                            for settings in &mut subscription_settings {
                                settings.resume_from = None;
                                settings.resume_sequence = None;
                            }
                        }
                    },
                }
            }
        } else {
            // First run / config mismatch skipped durable hydrate. Mark initialized
            // so a same-process stop/start does not replace bootstrap results.
            self.output_state.write().await.mark_initialized();
        }

        // Set up FutureQueueSource for temporal query support.
        // This creates a virtual source that polls the future queue and emits
        // FuturesDue control signals, integrating temporal queries into the
        // standard source subscription mechanism.
        debug!(
            "Query '{}' setting up FutureQueueSource for temporal queries",
            self.base.config.id
        );

        let future_queue_source = Arc::new(FutureQueueSource::new(
            continuous_query.future_queue(),
            self.base.config.id.clone(),
        ));

        // Subscribe BEFORE starting so the dispatcher exists when the polling loop runs
        let fq_receiver = future_queue_source
            .subscribe()
            .await
            .map_err(|e| anyhow::anyhow!("Failed to subscribe to FutureQueueSource: {e}"))?;

        // Store for lifecycle cleanup in stop()
        *self.future_queue_source.write().await = Some(Arc::clone(&future_queue_source));

        info!(
            "Query '{}' subscribing to {} sources: {:?}",
            self.base.config.id,
            self.base.config.sources.len(),
            self.base
                .config
                .sources
                .iter()
                .map(|s| &s.source_id)
                .collect::<Vec<_>>()
        );

        let mut bootstrap_channels: Vec<(
            String,
            tokio::sync::mpsc::Receiver<crate::channels::BootstrapEvent>,
            Option<
                tokio::sync::oneshot::Receiver<anyhow::Result<crate::bootstrap::BootstrapResult>>,
            >,
        )> = Vec::new();
        let mut subscription_tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();

        // Build list of sources to subscribe to
        let mut sources_to_subscribe: Vec<(String, Arc<dyn Source>, SourceSubscriptionSettings)> =
            Vec::new();

        // Add regular sources from SourceManager
        for (idx, subscription) in self.base.config.sources.iter().enumerate() {
            let source_id = &subscription.source_id;
            match self.source_manager.get_source_instance(source_id).await {
                Some(src) => {
                    sources_to_subscribe.push((
                        source_id.clone(),
                        src,
                        subscription_settings[idx].clone(),
                    ));
                }
                None => {
                    error!(
                        "Query '{}' failed to find source '{}' in SourceManager",
                        self.base.config.id, source_id
                    );
                    // Cleanup already-spawned tasks before returning error
                    for handle in subscription_tasks.drain(..) {
                        handle.abort();
                        let _ = handle.await;
                    }
                    self.base
                        .set_status(
                            ComponentStatus::Error,
                            Some(format!("Source '{source_id}' not found")),
                        )
                        .await;
                    return Err(crate::managers::ComponentNotFoundError::new(
                        "source",
                        source_id.as_str(),
                    )
                    .into());
                }
            }
        }

        // Compute per-source priority-queue ranks for same-timestamp
        // tie-breaking. See [`compute_source_ranks`]. `sources_to_subscribe` is
        // built in `config.sources` order, so index `i` here maps to
        // `config.sources[i]` and thus to `source_ranks[i]`.
        let source_ranks = compute_source_ranks(self.base.config.sources.len());

        // Compatibility validation: persistent queries must not use volatile sources.
        // A volatile source (supports_replay() == false) cannot guarantee event replay
        // after a restart, so resuming from checkpoints could produce incorrect results
        // (gaps in the data stream).
        if has_persistent_backend {
            let volatile_sources: Vec<&str> = sources_to_subscribe
                .iter()
                .filter(|(_, src, _)| !src.supports_replay())
                .map(|(id, _, _)| id.as_str())
                .collect();
            if !volatile_sources.is_empty() {
                let reason = format!(
                    "source(s) {volatile_sources:?} do not support replay; checkpoint-based recovery requires durable sources"
                );
                let msg = format!(
                    "Query '{}' has a persistent backend but {reason}",
                    self.base.config.id
                );
                error!("{msg}");
                self.base
                    .set_status(ComponentStatus::Error, Some(msg))
                    .await;
                return Err(crate::recovery::RecoveryError::IncompatibleSource {
                    query_id: self.base.config.id.clone(),
                    source_id: volatile_sources.join(", "),
                    reason,
                }
                .into());
            }
        }

        let mut position_handles: std::collections::HashMap<
            String,
            Arc<std::sync::atomic::AtomicU64>,
        > = std::collections::HashMap::new();

        // Subscribe to all sources. If a PositionUnavailable error occurs and
        // the AutoReset policy is active, we clear all persistent state and
        // retry the entire loop with resume_from cleared to trigger full
        // re-bootstrap. The retry runs at most once.
        let mut auto_reset_retry = false;

        'subscribe_loop: loop {
            // On AutoReset retry: clear resume positions so sources bootstrap from scratch.
            if auto_reset_retry {
                info!(
                    "Query '{}' auto-reset: clearing resume positions and re-subscribing all sources",
                    self.base.config.id
                );
                for (_, _, settings) in &mut sources_to_subscribe {
                    settings.resume_from = None;
                    settings.resume_sequence = None;
                    settings.request_position_handle = has_persistent_backend;
                }
                // Reset per-loop accumulators
                bootstrap_channels.clear();
                subscription_tasks.clear();
                position_handles.clear();
                self.bootstrap_state.write().await.clear();
                checkpoint_sequences_per_source.clear();
            }

            for (source_index, (source_id, source, settings)) in
                sources_to_subscribe.iter().enumerate()
            {
                let source_rank = source_ranks[source_index];
                let subscription_response = match source.subscribe(settings.clone()).await {
                    Ok(response) => response,
                    Err(e) => {
                        // Check if this is a PositionUnavailable error (gap detection)
                        if let Some(source_err) = e.downcast_ref::<crate::sources::SourceError>() {
                            match source_err {
                                crate::sources::SourceError::PositionUnavailable { .. } => {
                                    match self.resolved_recovery_policy {
                                        crate::recovery::RecoveryPolicy::Strict => {
                                            let msg = format!(
                                                "Query '{}' source '{}' cannot resume from checkpoint position (Strict policy): {e}",
                                                self.base.config.id, source_id
                                            );
                                            error!("{msg}");
                                            // Cleanup already-spawned tasks
                                            for handle in subscription_tasks.drain(..) {
                                                handle.abort();
                                                let _ = handle.await;
                                            }
                                            // Release position handles for already-subscribed sources
                                            for (sid, _, _) in &sources_to_subscribe {
                                                if let Some(src) = self
                                                    .source_manager
                                                    .get_source_instance(sid)
                                                    .await
                                                {
                                                    src.remove_position_handle(
                                                        &self.base.config.id,
                                                    )
                                                    .await;
                                                }
                                            }
                                            self.base
                                                .set_status(ComponentStatus::Error, Some(msg))
                                                .await;
                                            return Err(e.context(format!(
                                                "PositionUnavailable for source '{source_id}' with Strict recovery policy"
                                            )));
                                        }
                                        crate::recovery::RecoveryPolicy::AutoReset => {
                                            if auto_reset_retry {
                                                // Already retried once — don't loop forever
                                                let msg = format!(
                                                    "Query '{}' auto-reset retry failed for source '{}': {e}",
                                                    self.base.config.id, source_id
                                                );
                                                error!("{msg}");
                                                for handle in subscription_tasks.drain(..) {
                                                    handle.abort();
                                                    let _ = handle.await;
                                                }
                                                // Release position handles for already-subscribed sources
                                                for (sid, _, _) in &sources_to_subscribe {
                                                    if let Some(src) = self
                                                        .source_manager
                                                        .get_source_instance(sid)
                                                        .await
                                                    {
                                                        src.remove_position_handle(
                                                            &self.base.config.id,
                                                        )
                                                        .await;
                                                    }
                                                }
                                                self.base
                                                    .set_status(ComponentStatus::Error, Some(msg))
                                                    .await;
                                                return Err(e.context(
                                                    "AutoReset retry failed with PositionUnavailable",
                                                ));
                                            }

                                            warn!(
                                                "Query '{}' source '{}' position unavailable — AutoReset: wiping persistent state and re-bootstrapping all sources",
                                                self.base.config.id, source_id
                                            );

                                            // Abort already-spawned subscription tasks from this loop iteration
                                            for handle in subscription_tasks.drain(..) {
                                                handle.abort();
                                                let _ = handle.await;
                                            }

                                            // Drain queued events so stale pre-reset events don't
                                            // get processed after re-bootstrap.
                                            let drained = self.priority_queue.drain().await;
                                            if !drained.is_empty() {
                                                debug!(
                                                    "Query '{}' auto-reset: drained {} stale events from priority queue",
                                                    self.base.config.id, drained.len()
                                                );
                                            }

                                            // Release position handles for sources that subscribed
                                            // before the failure, so they can advance their watermark.
                                            for (sid, _, _) in &sources_to_subscribe {
                                                if let Some(src) = self
                                                    .source_manager
                                                    .get_source_instance(sid)
                                                    .await
                                                {
                                                    src.remove_position_handle(
                                                        &self.base.config.id,
                                                    )
                                                    .await;
                                                }
                                            }

                                            // Clear all persistent state. If clearing fails,
                                            // abort startup rather than mixing stale state with
                                            // a fresh bootstrap.
                                            if has_persistent_backend {
                                                let current_hash =
                                                    super::compute_config_hash(&self.base.config);
                                                let stores = DurableOutputStores {
                                                    checkpoint_store: checkpoint_store.clone(),
                                                    outbox_writer: self
                                                        .outbox_writer
                                                        .read()
                                                        .await
                                                        .clone(),
                                                    live_results_writer: self
                                                        .live_results_writer
                                                        .read()
                                                        .await
                                                        .clone(),
                                                };
                                                let plan = match plan_output_generation(
                                                    &self.output_state,
                                                    &stores,
                                                    &self.base.config.id,
                                                )
                                                .await
                                                {
                                                    Ok(plan) => plan,
                                                    Err(e) => {
                                                        let msg = format!(
                                                            "Query '{}' failed to read output generation before source-gap AutoReset: {e}",
                                                            self.base.config.id
                                                        );
                                                        error!("{msg}");
                                                        self.base
                                                            .set_status(
                                                                ComponentStatus::Error,
                                                                Some(msg.clone()),
                                                            )
                                                            .await;
                                                        return Err(anyhow::anyhow!(msg));
                                                    }
                                                };
                                                // Marker, then output wipe, then indexes. A crash
                                                // mid-clear is finished on the next start.
                                                if let Err(e) =
                                                    autoreset_rebuild_after_output_inconsistency(
                                                        &self.base.config.id,
                                                        current_hash,
                                                        self.base.config.enable_bootstrap,
                                                        plan,
                                                        &self.output_state,
                                                        &stores,
                                                        PersistentIndexHandles {
                                                            session_control: &session_control,
                                                            element_index: &element_index,
                                                            archive_index: &archive_index,
                                                            result_index: &result_index,
                                                            future_queue: &future_queue,
                                                        },
                                                    )
                                                    .await
                                                {
                                                    let msg = format!(
                                                        "Query '{}' AutoReset failed to rebuild after source gap: {e}",
                                                        self.base.config.id
                                                    );
                                                    error!("{msg}");
                                                    self.base
                                                        .set_status(
                                                            ComponentStatus::Error,
                                                            Some(msg.clone()),
                                                        )
                                                        .await;
                                                    return Err(anyhow::anyhow!(msg));
                                                }
                                            }

                                            hydrate_output = false;
                                            auto_reset_retry = true;
                                            continue 'subscribe_loop;
                                        }
                                    }
                                }
                            }
                        }

                        // Generic (non-PositionUnavailable) subscribe error
                        error!(
                            "Query '{}' failed to subscribe to source '{}': {}",
                            self.base.config.id, source_id, e
                        );
                        // Cleanup already-spawned tasks before returning error
                        for handle in subscription_tasks.drain(..) {
                            handle.abort();
                            let _ = handle.await;
                        }
                        // Release position handles for already-subscribed sources
                        for (sid, _, _) in &sources_to_subscribe {
                            if let Some(src) = self.source_manager.get_source_instance(sid).await {
                                src.remove_position_handle(&self.base.config.id).await;
                            }
                        }
                        self.base
                            .set_status(
                                ComponentStatus::Error,
                                Some(format!("Failed to subscribe to source '{source_id}': {e}")),
                            )
                            .await;
                        return Err(anyhow::anyhow!(
                            "Failed to subscribe to source '{source_id}': {e}"
                        ));
                    }
                };

                info!(
                    "Query '{}' successfully subscribed to source '{}'",
                    self.base.config.id, source_id
                );

                // Store bootstrap channel if provided
                // Also initialize bootstrap state only for sources that support bootstrap
                if let Some(bootstrap_rx) = subscription_response.bootstrap_receiver {
                    bootstrap_channels.push((
                        source_id.clone(),
                        bootstrap_rx,
                        subscription_response.bootstrap_result_receiver,
                    ));
                    self.bootstrap_state
                        .write()
                        .await
                        .insert(source_id.to_string(), BootstrapPhase::NotStarted);
                }

                // Collect position handle if source provides one
                if let Some(handle) = subscription_response.position_handle {
                    // Seed the handle with the query's checkpoint sequence (if
                    // resuming) so the source includes this subscriber in its
                    // min-watermark from the start. Without this, a resuming
                    // query whose handle stays at u64::MAX would be invisible to
                    // the min-watermark, letting upstream advance past its
                    // checkpoint. First-run queries (no checkpoint) leave the
                    // handle at u64::MAX ("no position confirmed yet").
                    if let Some(seq) = checkpoint_sequences_per_source.get(source_id) {
                        handle.store(*seq, std::sync::atomic::Ordering::Release);
                    }
                    position_handles.insert(source_id.clone(), handle);
                }

                // Spawn task to forward events from receiver to priority queue
                let mut receiver = subscription_response.receiver;
                let priority_queue = self.priority_queue.clone();
                let query_id = self.base.config.id.clone();
                let source_id_clone = source_id.clone();
                let instance_id = self.instance_id.clone();
                // Constant rank captured per forwarder; stamped onto each event
                // at enqueue time so the priority queue can break cross-source
                // ties deterministically.
                let forwarder_source_rank = source_rank;

                // Get source dispatch mode to determine enqueue strategy
                let dispatch_mode = source.dispatch_mode();
                let use_blocking_enqueue =
                    matches!(dispatch_mode, crate::channels::DispatchMode::Channel);

                let span = tracing::info_span!(
                    "query_source_forwarder",
                    instance_id = %instance_id,
                    component_id = %query_id,
                    component_type = "query"
                );
                let task = tokio::spawn(
                    async move {
                        debug!(
                            "Query '{query_id}' started event forwarder for source '{source_id_clone}' (dispatch_mode: {dispatch_mode:?}, blocking_enqueue: {use_blocking_enqueue})"
                        );

                        loop {
                            match receiver.recv().await {
                                Ok(arc_event) => {
                                    let entry = Arc::new(RankedSourceEvent::new(
                                        arc_event,
                                        forwarder_source_rank,
                                    ));
                                    // Use appropriate enqueue method based on dispatch mode
                                    if use_blocking_enqueue {
                                        // Channel mode: Use blocking enqueue to prevent message loss
                                        // This creates backpressure when the priority queue is full
                                        priority_queue
                                            .enqueue_wait(entry)
                                            .await;
                                    } else {
                                        // Broadcast mode: Use non-blocking enqueue to prevent deadlock
                                        // Messages may be dropped when priority queue is full
                                        if !priority_queue
                                            .enqueue(entry)
                                            .await
                                        {
                                            warn!(
                                                "Query '{query_id}' priority queue at capacity, dropping event from source '{source_id_clone}' (broadcast mode)"
                                            );
                                        }
                                    }
                                }
                                Err(e) => {
                                    error!(
                                        "Query '{query_id}' receiver error for source '{source_id_clone}': {e}"
                                    );
                                    info!(
                                        "Query '{query_id}' channel closed for source '{source_id_clone}'"
                                    );
                                    break;
                                }
                            }
                        }

                        debug!("Query '{query_id}' event forwarder exited for source '{source_id_clone}'");
                    }
                    .instrument(span),
                );

                subscription_tasks.push(task);
            }

            // All sources subscribed successfully — break out of the retry loop
            break;
        }

        // Store subscription tasks and record subscribed source IDs for cleanup in stop()
        *self.subscription_tasks.write().await = subscription_tasks;
        *self.subscribed_source_ids.write().await = sources_to_subscribe
            .iter()
            .map(|(id, _, _)| id.clone())
            .collect();

        // Wrap continuous_query in Arc for sharing across tasks
        let continuous_query = Arc::new(continuous_query);

        // Gate that blocks the streaming event processor until bootstrap completes.
        // Events buffer safely in the priority queue during bootstrap.
        let (bootstrap_gate_tx, bootstrap_gate_rx) = tokio::sync::oneshot::channel::<()>();

        if has_persistent_backend
            && (!bootstrap_channels.is_empty()
                || (self.base.config.enable_bootstrap && !hydrate_output))
        {
            let mark_started: anyhow::Result<()> = async {
                if hydrate_output && !bootstrap_channels.is_empty() {
                    anyhow::bail!(
                        "source returned bootstrap while resuming completed query indexes"
                    );
                }
                if bootstrap_channels.is_empty() {
                    let control = session_control
                        .as_ref()
                        .context("persistent bootstrap requires session control")?;
                    let session = SessionGuard::begin(control.clone())
                        .await
                        .context("begin empty bootstrap output")?;
                    checkpoint_store
                        .stage_result_sequence(&self.base.config.id, 0)
                        .await
                        .context("stage empty bootstrap result sequence")?;
                    session
                        .commit()
                        .await
                        .context("commit empty bootstrap output")?;
                    checkpoint_store
                        .write_config_hash(self.config_hash)
                        .await
                        .context("complete empty bootstrap recovery marker")?;
                }
                Ok(())
            }
            .await;
            if let Err(error) = mark_started {
                for handle in self.subscription_tasks.write().await.drain(..) {
                    handle.abort();
                    let _ = handle.await;
                }
                for (_, source, _) in &sources_to_subscribe {
                    source.remove_position_handle(&self.base.config.id).await;
                }
                self.priority_queue.drain().await;
                self.base
                    .set_status(ComponentStatus::Error, Some(format!("{error:#}")))
                    .await;
                return Err(error);
            }
        }
        if !bootstrap_channels.is_empty() {
            info!(
                "Query '{}' starting bootstrap from {} sources",
                self.base.config.id,
                bootstrap_channels.len()
            );

            // Emit bootstrapStarted control signal
            let mut metadata = HashMap::new();
            metadata.insert(
                "control_signal".to_string(),
                serde_json::json!("bootstrapStarted"),
            );
            metadata.insert(
                "source_count".to_string(),
                serde_json::json!(bootstrap_channels.len()),
            );

            let control_result = QueryResult::new(
                self.base.config.id.clone(),
                0,
                chrono::Utc::now(),
                vec![],
                metadata,
            );

            // Dispatch the control signal to all subscribed reactions
            self.base.dispatch_query_result(control_result).await.ok();
            info!(
                "[BOOTSTRAP] Emitted bootstrapStarted signal for query '{}'",
                self.base.config.id
            );

            // Process bootstrap events from each source
            let continuous_query_clone = continuous_query.clone();
            let base_dispatchers = self.base.dispatchers.clone();
            let query_id = self.base.config.id.clone();
            let bootstrap_state = self.bootstrap_state.clone();
            let instance_id = self.instance_id.clone();
            let bootstrap_output_state = self.output_state.clone();
            let bootstrap_processing = Arc::new(tokio::sync::Mutex::new(()));

            let mut bootstrap_handles = Vec::new();
            let mut abort_handles = Vec::new();

            for (source_id, mut bootstrap_rx, bootstrap_result_rx) in bootstrap_channels {
                // Mark source bootstrap as in progress
                bootstrap_state
                    .write()
                    .await
                    .insert(source_id.to_string(), BootstrapPhase::InProgress);

                info!(
                    "[BOOTSTRAP] Query '{query_id}' processing bootstrap from source '{source_id}'"
                );

                let continuous_query_ref = continuous_query_clone.clone();
                let query_id_clone = query_id.clone();
                let source_id_clone = source_id.clone();
                let bootstrap_state_clone = bootstrap_state.clone();
                let instance_id_clone = instance_id.clone();
                let output_state_clone = bootstrap_output_state.clone();
                let processing = bootstrap_processing.clone();

                let span = tracing::info_span!(
                    "query_bootstrap",
                    instance_id = %instance_id_clone,
                    component_id = %query_id,
                    component_type = "query"
                );
                let handle: tokio::task::JoinHandle<(String, u64, anyhow::Result<Option<crate::bootstrap::BootstrapResult>>)> = tokio::spawn(
                    async move {
                        let mut count = 0u64;

                        while let Some(bootstrap_event) = bootstrap_rx.recv().await {
                            let _processing = processing.lock().await;
                            count += 1;

                            // Process bootstrap change through ContinuousQuery
                            match continuous_query_ref
                                .process_source_change(bootstrap_event.change)
                                .await
                            {
                                Ok(results) => {
                                    if !results.is_empty() {
                                        debug!(
                                            "[BOOTSTRAP] Query '{}' received {} results from bootstrap event {}",
                                            query_id_clone, results.len(), count
                                        );

                                        // Convert results to ResultDiffs and apply to output state.
                                        // During bootstrap, we only update the result set (no outbox
                                        // push, no sequence increment, no dispatch to reactions).
                                        let diffs: Vec<ResultDiff> = results
                                            .iter()
                                            .map(|ctx| match ctx {
                                                QueryPartEvaluationContext::Adding { after, row_signature } => {
                                                    ResultDiff::Add {
                                                        data: convert_query_variables_to_json(after),
                                                        row_signature: *row_signature,
                                                    }
                                                }
                                                QueryPartEvaluationContext::Removing { before, row_signature } => {
                                                    ResultDiff::Delete {
                                                        data: convert_query_variables_to_json(before),
                                                        row_signature: *row_signature,
                                                    }
                                                }
                                                QueryPartEvaluationContext::Updating { before, after, row_signature } => {
                                                    let after_json = convert_query_variables_to_json(after);
                                                    ResultDiff::Update {
                                                        data: after_json.clone(),
                                                        before: convert_query_variables_to_json(before),
                                                        after: after_json,
                                                        grouping_keys: None,
                                                        row_signature: *row_signature,
                                                    }
                                                }
                                                QueryPartEvaluationContext::Aggregation { before, after, row_signature, .. } => {
                                                    ResultDiff::Aggregation {
                                                        before: before.as_ref().map(convert_query_variables_to_json),
                                                        after: convert_query_variables_to_json(after),
                                                        row_signature: *row_signature,
                                                    }
                                                }
                                                QueryPartEvaluationContext::Noop => ResultDiff::Noop,
                                            })
                                            .collect();

                                        let mut state = output_state_clone.write().await;
                                        state.apply_diffs(&diffs);
                                    }
                                }
                                Err(e) => {
                                    return (source_id_clone.clone(), count, Err(anyhow::anyhow!(
                                        "source '{source_id_clone}': failed to process bootstrap event: {e}"
                                    )));
                                }
                            }
                        }

                        info!(
                            "[BOOTSTRAP] Query '{query_id_clone}' completed bootstrap from source '{source_id_clone}' ({count} events)"
                        );

                        // Mark source bootstrap as completed
                        {
                            let mut state = bootstrap_state_clone.write().await;
                            state.insert(source_id_clone.to_string(), BootstrapPhase::Completed);
                        }

                        // Await the BootstrapResult from the source's bootstrap provider.
                        // This carries the optional source_position snapshot boundary.
                        // A provider failure (Ok(Err)) or a dropped result channel
                        // (Err) is propagated as an Err so the supervisor can
                        // transition the query to the Error state. Errors are carried
                        // as anyhow::Error to preserve the context chain, matching the
                        // internal-module convention.
                        let bootstrap_result: anyhow::Result<Option<crate::bootstrap::BootstrapResult>> =
                            if let Some(rx) = bootstrap_result_rx {
                                match rx.await {
                                    Ok(Ok(result)) => {
                                        debug!(
                                            "[BOOTSTRAP] Query '{}' received handover from source '{}': \
                                             source_position={:?}",
                                            query_id_clone, source_id_clone,
                                            result.source_position.as_ref().map(|p| p.len())
                                        );
                                        Ok(Some(result))
                                    }
                                    Ok(Err(e)) => {
                                        error!(
                                            "[BOOTSTRAP] Query '{query_id_clone}' bootstrap provider failed for source '{source_id_clone}': {e:#}"
                                        );
                                        Err(e).context(format!("source '{source_id_clone}'"))
                                    }
                                    Err(_) => {
                                        // The sender was dropped without producing a
                                        // result. This is a silent-failure path (e.g. a
                                        // provider task panicked before sending), so
                                        // treat it as a bootstrap failure rather than
                                        // letting the query proceed to Running.
                                        error!(
                                            "[BOOTSTRAP] Query '{query_id_clone}' bootstrap result channel dropped for source '{source_id_clone}' (provider may have failed)"
                                        );
                                        Err(anyhow::anyhow!(
                                            "source '{source_id_clone}': bootstrap result channel dropped without a result"
                                        ))
                                    }
                                }
                            } else {
                                Ok(None)
                            };

                        (source_id_clone, count, bootstrap_result)
                    }
                    .instrument(span),
                );
                abort_handles.push(handle.abort_handle());
                bootstrap_handles.push(handle);
            }

            // Supervisor task: joins all bootstrap tasks, computes handover
            // checkpoints, emits the bootstrapCompleted signal, and opens the gate.
            // Also handles panics by transitioning to Error.
            {
                let reporter_clone = self.base.status_handle();
                let query_id_clone = self.base.config.id.clone();
                let instance_id_clone = self.instance_id.clone();
                let base_dispatchers_clone = base_dispatchers.clone();
                let checkpoint_store_for_supervisor = checkpoint_store.clone();
                let session_control_for_supervisor = session_control.clone();
                let (supervisor_shutdown_tx, mut supervisor_shutdown_rx) =
                    tokio::sync::oneshot::channel();
                let output_state_for_supervisor = self.output_state.clone();
                let live_results_for_supervisor = self.live_results_writer.read().await.clone();
                let source_abort_handles = abort_handles.clone();
                let config_hash = self.config_hash;

                let span = tracing::info_span!(
                    "bootstrap_supervisor",
                    instance_id = %instance_id_clone,
                    component_id = %query_id_clone,
                    component_type = "query"
                );
                let supervisor_handle = tokio::spawn(
                    async move {
                        let mut pending: futures::stream::FuturesUnordered<_> =
                            bootstrap_handles.into_iter().collect();
                        let mut workers_cancelled = false;
                        let handover: anyhow::Result<()> = async {
                            let mut positions = HashMap::new();
                            while let Some(joined) = futures::StreamExt::next(&mut pending).await {
                                let (source_id, event_count, result) = match joined {
                                    Ok(result) => result,
                                    Err(error) if error.is_cancelled() => {
                                        workers_cancelled = true;
                                        anyhow::bail!("bootstrap worker cancelled during stop");
                                    }
                                    Err(error) => {
                                        return Err(error).context("bootstrap task failed");
                                    }
                                };
                                let position = result?.and_then(|result| result.source_position);
                                match position {
                                    Some(position) if position.len() <= crate::sources::base::SourceBase::MAX_SOURCE_POSITION_BYTES => {
                                        positions.insert(source_id, position);
                                    }
                                    // No indexed snapshot data needs a boundary. Recovery
                                    // replays this source from sequence zero instead.
                                    None if event_count == 0 => {}
                                    _ if checkpoint_store_for_supervisor.is_persistent() => {
                                        anyhow::bail!("source '{source_id}': persistent bootstrap requires a valid snapshot boundary");
                                    }
                                    _ => {}
                                }
                            }
                            persist_bootstrap_boundary(
                                &query_id_clone,
                                config_hash,
                                &checkpoint_store_for_supervisor,
                                &session_control_for_supervisor,
                                &positions,
                                &output_state_for_supervisor,
                                &live_results_for_supervisor,
                            ).await
                        }
                        .await;
                        if let Err(error) = handover {
                            for handle in &source_abort_handles {
                                handle.abort();
                            }
                            while futures::StreamExt::next(&mut pending).await.is_some() {}
                            if workers_cancelled {
                                return;
                            }
                            let message = format!("Bootstrap failed: {error:#}");
                            error!("[BOOTSTRAP] Query '{query_id_clone}' {message}");
                            reporter_clone.set_status(ComponentStatus::Error, Some(message)).await;
                            // Dropping the sender cancels the processor, never authorizes tail processing.
                            return;
                        }

                        // Emit bootstrapCompleted control signal
                        let mut metadata = HashMap::new();
                        metadata.insert(
                            "control_signal".to_string(),
                            serde_json::json!("bootstrapCompleted"),
                        );

                        let control_result = QueryResult::new(
                            query_id_clone.clone(),
                            0,
                            chrono::Utc::now(),
                            vec![],
                            metadata,
                        );

                        let arc_result = Arc::new(control_result);

                        // Dispatch bootstrapCompleted signal to all reactions
                        // without letting a full subscriber channel block stop.
                        let dispatched = tokio::select! {
                            biased;
                            _ = &mut supervisor_shutdown_rx => return,
                            dispatched = async {
                                let dispatchers = base_dispatchers_clone.read().await;
                                let mut dispatched = false;
                                for dispatcher in dispatchers.iter() {
                                    if dispatcher.dispatch_change(arc_result.clone()).await.is_ok() {
                                        dispatched = true;
                                    }
                                }
                                dispatched
                            } => dispatched,
                        };

                        if !dispatched {
                            debug!(
                                "No reactions subscribed to query '{query_id_clone}' for bootstrapCompleted signal"
                            );
                        } else {
                            info!(
                                "[BOOTSTRAP] Emitted bootstrapCompleted signal for query '{query_id_clone}'"
                            );
                        }

                        // Open the bootstrap gate so the event processor can start
                        let _ = bootstrap_gate_tx.send(());
                        info!("[BOOTSTRAP] Query '{query_id_clone}' bootstrap gate opened");
                    }
                    .instrument(span),
                );
                *self.bootstrap_supervisor.write().await =
                    Some((supervisor_shutdown_tx, supervisor_handle));
            }

            // Store abort handles for cleanup on stop()
            *self.bootstrap_abort_handles.write().await = abort_handles;
        } else {
            info!(
                "Query '{}' no bootstrap channels, skipping bootstrap",
                self.base.config.id
            );
            // No bootstrap needed — open the gate immediately
            let _ = bootstrap_gate_tx.send(());
        }

        // Spawn FutureQueueSource forwarder task (same pattern as other sources)
        {
            let fq_priority_queue = self.priority_queue.clone();
            let fq_forwarder = tokio::spawn(async move {
                let mut receiver = fq_receiver;
                while let Ok(event) = receiver.recv().await {
                    // The FutureQueueSource is a synthetic per-query source not
                    // present in `config.sources`. Rank it after every real
                    // source (u32::MAX) so that, on a timestamp tie, its
                    // re-evaluation signals order deterministically last. Its
                    // own monotonic sequence still breaks ties among its events.
                    fq_priority_queue
                        .enqueue_wait(Arc::new(RankedSourceEvent::new(event, u32::MAX)))
                        .await;
                }
            });
            self.subscription_tasks.write().await.push(fq_forwarder);
        }

        // Spawn event processor task that reads from priority queue
        let continuous_query_for_processor = continuous_query.clone();
        let checkpoint_store_for_processor = checkpoint_store.clone();
        let checkpoint_store_for_dispatch: Option<Arc<dyn CheckpointStore>> =
            Some(checkpoint_store.clone());
        let base_dispatchers = self.base.dispatchers.clone();
        let query_id = self.base.config.id.clone();
        let output_state = self.output_state.clone();
        let task_handle_clone = self.base.task_handle.clone();
        let priority_queue = self.priority_queue.clone();
        let instance_id = self.instance_id.clone();
        let reporter_for_processor = self.base.status_handle();
        let subscriptions_for_processor = self.subscription_tasks.clone();
        let sources_for_processor = self.source_manager.clone();
        let fq_source_for_processor = Arc::clone(&future_queue_source);
        // Retain clones on `DrasiQuery` so `stop()` preserves WAL watermark
        // protection while the persistent query is paused; cleared only on
        // removal (`teardown_query`), reconfiguration, or startup failure.
        *self.retained_position_handles.write().await = position_handles.clone();
        let retained_handles_for_processor = self.retained_position_handles.clone();
        let position_handles_for_processor = position_handles;
        let outbox_writer_for_processor = self.outbox_writer.read().await.clone();
        let live_results_writer_for_processor = self.live_results_writer.read().await.clone();
        let output_metrics_for_processor = self.output_metrics.clone();
        let source_ids_for_processor: Vec<String> = self
            .base
            .config
            .sources
            .iter()
            .map(|s| s.source_id.clone())
            .collect();

        // Create shutdown channel for graceful termination
        let (shutdown_tx, mut shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        self.base.set_shutdown_tx(shutdown_tx).await;

        let span = tracing::info_span!(
            "query_processor",
            instance_id = %instance_id,
            component_id = %query_id,
            component_type = "query"
        );
        let handle = tokio::spawn(
            async move {
                info!("Query '{query_id}' waiting for bootstrap gate before processing events");

                // Wait for bootstrap to complete (or immediate signal if no bootstrap).
                // If shutdown arrives while waiting, exit cleanly.
                tokio::select! {
                    biased;

                    _ = &mut shutdown_rx => {
                        info!(
                            "Query '{query_id}' received shutdown during bootstrap wait, exiting"
                        );
                        return;
                    }

                    result = bootstrap_gate_rx => {
                        if result.is_err() {
                            for handle in subscriptions_for_processor.write().await.drain(..) {
                                handle.abort();
                                let _ = handle.await;
                            }
                            retained_handles_for_processor.write().await.clear();
                            for source_id in &source_ids_for_processor {
                                if let Some(source) = sources_for_processor.get_source_instance(source_id).await {
                                    source.remove_position_handle(&query_id).await;
                                }
                            }
                            priority_queue.drain().await;
                            return;
                        }
                    }
                }

                // Bootstrap complete — transition to Running only if still Starting.
                // If stop() was called during bootstrap, status may already be
                // Stopping and we must not overwrite it.
                let should_run = matches!(reporter_for_processor.get_status().await, ComponentStatus::Starting);

                if should_run {
                    reporter_for_processor.set_status(
                        ComponentStatus::Running,
                        Some("Query started successfully".to_string()),
                    ).await;
                } else {
                    let current = reporter_for_processor.get_status().await;
                    warn!(
                        "Query '{query_id}' bootstrap completed but status is {current:?}, \
                         skipping transition to Running"
                    );
                    return;
                }

                // Start FutureQueueSource after bootstrap completes
                if let Err(e) = fq_source_for_processor.start().await {
                    error!("Query '{query_id}' failed to start FutureQueueSource: {e}");
                    reporter_for_processor
                        .set_status(
                            ComponentStatus::Error,
                            Some(format!("Future queue start failed: {e}")),
                        )
                        .await;
                    return;
                }

                info!("Query '{query_id}' starting priority queue event processor");

                // Initialize the crash-recovery dedup filter from stored checkpoints
                // (if resuming) so buffered streaming events at or below the
                // checkpoint sequence are filtered on replay.
                let mut dedup = super::SequenceDedup::new(checkpoint_sequences_per_source.clone());

                loop {
                    // Check if query is still running
                    let current_status = reporter_for_processor.get_status().await;
                    if !matches!(current_status, ComponentStatus::Running) {
                        info!(
                            "Query '{query_id}' status changed to non-running ({current_status:?}), exiting processing loop"
                        );
                        break;
                    }

                    tokio::select! {
                        biased;

                        _ = &mut shutdown_rx => {
                            info!(
                                "Query '{query_id}' received shutdown signal, exiting processing loop"
                            );
                            break;
                        }

                        // Dequeue events from priority queue (blocks until available)
                        arc_event = priority_queue.dequeue() => {
                            let arc_event = Arc::try_unwrap(arc_event)
                                .unwrap_or_else(|entry| (*entry).clone())
                                .into_event();
                            // Try to extract without cloning if we have sole ownership (zero-copy path).
                            let parts =
                                match SourceEventWrapper::try_unwrap_arc(arc_event) {
                                    Ok(parts) => parts,
                                    Err(arc) => {
                                        crate::channels::events::SourceEventParts {
                                            source_id: arc.source_id.clone(),
                                            event: arc.event.clone(),
                                            timestamp: arc.timestamp,
                                            profiling: arc.profiling.clone(),
                                            sequence: arc.sequence,
                                            source_position: arc.source_position.clone(),
                                        }
                                    }
                                };
                            let source_id = parts.source_id;
                            let event = parts.event;
                            let profiling_opt = parts.profiling;
                            let sequence = parts.sequence;
                            let source_position = parts.source_position;

                            debug!("Query '{query_id}' processing event from source '{source_id}'");

                            match event {
                                SourceEvent::Control(SourceControl::FuturesDue) => {
                                    // Drain all due futures atomically within sessions
                                    loop {
                                        let outbox = outbox_writer_for_processor.clone();
                                        let live = live_results_writer_for_processor.clone();
                                        let checkpoint_for_output =
                                            checkpoint_store_for_dispatch.clone();
                                        let output_state_for_stage = output_state.clone();
                                        let query_id_for_stage = query_id.clone();
                                        let staged_seq = StagedOutputSequence::new();
                                        let staged_seq_for_hook = staged_seq.clone();
                                        match continuous_query_for_processor
                                            .process_due_futures_with_hook(move |results, source_id| {
                                                let diffs = evaluation_contexts_to_diffs(results);
                                                let source_id = source_id.to_string();
                                                async move {
                                                    let staged = stage_durable_query_output(
                                                        &diffs,
                                                        &source_id,
                                                        &query_id_for_stage,
                                                        &output_state_for_stage,
                                                        &outbox,
                                                        &live,
                                                        &checkpoint_for_output,
                                                        crate::profiling::ProfilingMetadata::default(),
                                                    )
                                                    .await?;
                                                    staged_seq_for_hook.record(staged)
                                                }
                                            })
                                            .await
                                        {
                                            Ok(Some(due_result)) => {
                                                if !due_result.results.is_empty() {
                                                    let profiling = crate::profiling::ProfilingMetadata::new();
                                                    dispatch_query_results(
                                                        &due_result.results,
                                                        &due_result.source_id,
                                                        &query_id,
                                                        &output_state,
                                                        &base_dispatchers,
                                                        profiling,
                                                        &output_metrics_for_processor,
                                                        staged_seq.take(),
                                                    )
                                                    .await;
                                                }
                                            }
                                            Ok(None) => break,
                                            Err(e) => {
                                                let msg = format!(
                                                    "Query '{query_id}' failed to process due futures: {e}"
                                                );
                                                error!("{msg}");
                                                reporter_for_processor
                                                    .set_status(ComponentStatus::Error, Some(msg))
                                                    .await;
                                                break;
                                            }
                                        }
                                    }
                                    continue;
                                }
                                SourceEvent::Change(source_change) => {
                                    if dedup.should_skip(&source_id, sequence) {
                                        debug!(
                                            "Query '{query_id}' skipping duplicate event from '{source_id}' (seq={seq}, checkpoint={cp})",
                                            seq = sequence,
                                            cp = dedup.checkpoint_for(&source_id).unwrap_or(0)
                                        );
                                        continue;
                                    }

                                    let mut profiling =
                                        profiling_opt.unwrap_or_else(crate::profiling::ProfilingMetadata::new);
                                    profiling.query_receive_ns = Some(crate::profiling::timestamp_ns());
                                    profiling.query_core_call_ns = Some(crate::profiling::timestamp_ns());

                                    // Stage checkpoint and durable output inside the session.
                                    // These writes commit atomically with index updates.
                                    let cp_store = checkpoint_store_for_processor.clone();
                                    let cp_source_id = source_id.clone();
                                    let cp_position = source_position.clone();
                                    let outbox = outbox_writer_for_processor.clone();
                                    let live = live_results_writer_for_processor.clone();
                                    let checkpoint_for_output =
                                        checkpoint_store_for_dispatch.clone();
                                    let output_state_for_stage = output_state.clone();
                                    let query_id_for_stage = query_id.clone();
                                    let source_id_for_stage = source_id.clone();
                                    let staged_seq = StagedOutputSequence::new();
                                    let staged_seq_for_hook = staged_seq.clone();
                                    let profiling_for_stage = profiling.clone();
                                    let hook = move |results: &[QueryPartEvaluationContext]| {
                                        let diffs = evaluation_contexts_to_diffs(results);
                                        async move {
                                            // Enforce position size limit at checkpoint time:
                                            // oversized positions are skipped to preserve the
                                            // last known good position in the store.
                                            let pos_ref = match &cp_position {
                                                Some(p) if p.len() <= crate::sources::base::SourceBase::MAX_SOURCE_POSITION_BYTES => Some(p),
                                                _ => None,
                                            };
                                            cp_store
                                                .stage_checkpoint(&cp_source_id, sequence, pos_ref)
                                                .await?;
                                            let staged = stage_durable_query_output(
                                                &diffs,
                                                &source_id_for_stage,
                                                &query_id_for_stage,
                                                &output_state_for_stage,
                                                &outbox,
                                                &live,
                                                &checkpoint_for_output,
                                                profiling_for_stage,
                                            )
                                            .await?;
                                            staged_seq_for_hook.record(staged)
                                        }
                                    };

                                    match continuous_query_for_processor
                                        .process_source_change_with_hook(source_change, hook)
                                        .await
                                    {
                                        Ok(results) => {
                                            profiling.query_core_return_ns = Some(crate::profiling::timestamp_ns());

                                            // Advance dedup and notify source on successful commit
                                            dedup.advance(&source_id, sequence);

                                            if let Some(handle) = position_handles_for_processor.get(&source_id) {
                                                handle.store(sequence, std::sync::atomic::Ordering::Release);
                                            }

                                            if !results.is_empty() {
                                                profiling.query_send_ns = Some(crate::profiling::timestamp_ns());
                                                dispatch_query_results(
                                                    &results,
                                                    &source_id,
                                                    &query_id,
                                                    &output_state,
                                                    &base_dispatchers,
                                                    profiling,
                                                    &output_metrics_for_processor,
                                                    staged_seq.take(),
                                                )
                                                .await;
                                            }
                                        }
                                        Err(e) => {
                                            let msg = format!(
                                                "Query '{query_id}' failed to process source change: {e}"
                                            );
                                            error!("{msg}");
                                            reporter_for_processor
                                                .set_status(ComponentStatus::Error, Some(msg))
                                                .await;
                                            break;
                                        }
                                    }
                                }
                                SourceEvent::Control(_) => {
                                    debug!("Query '{query_id}' ignoring control event from source '{source_id}'");
                                    continue;
                                }
                            }
                        }
                    }
                }

                fq_source_for_processor.stop().await;

            info!("Query '{query_id}' processing task exited");
        }
        .instrument(span),
    );

        // Store the task handle
        *task_handle_clone.write().await = Some(handle);

        Ok(())
    }

    async fn stop(&self) -> Result<()> {
        let status = self.base.get_status().await;
        if status == ComponentStatus::Stopped {
            return Ok(());
        }
        // Like the graph, allow same-state updates; otherwise use its transition rules.
        anyhow::ensure!(
            status == ComponentStatus::Stopping
                || is_valid_transition(&ComponentKind::Query, &status, &ComponentStatus::Stopping),
            "Cannot stop query '{}' while it is {status:?}",
            self.base.config.id
        );

        log_component_stop("Query", &self.base.config.id);

        // Error is not a quiescent state: failed queries need the same resource
        // cleanup as running queries before they can report Stopped.
        self.base
            .set_status(
                ComponentStatus::Stopping,
                Some("Stopping query".to_string()),
            )
            .await;

        // Cancel post-worker dispatch and abort workers before joining the supervisor.
        let supervisor =
            self.bootstrap_supervisor
                .write()
                .await
                .take()
                .map(|(shutdown_tx, supervisor)| {
                    let _ = shutdown_tx.send(());
                    supervisor
                });
        let bootstrap_aborts: Vec<_> = {
            let mut handles = self.bootstrap_abort_handles.write().await;
            handles.drain(..).collect()
        };
        for handle in bootstrap_aborts {
            handle.abort();
        }
        if let Some(supervisor) = supervisor {
            if let Err(error) = supervisor.await {
                warn!(
                    "Query '{}' bootstrap supervisor failed during stop: {error}",
                    self.base.config.id
                );
            }
        }

        // Drain and abort source subscription forwarders so they don't leak across restarts
        let subscription_handles: Vec<_> = {
            let mut tasks = self.subscription_tasks.write().await;
            tasks.drain(..).collect()
        };

        for handle in subscription_handles {
            handle.abort();
            let _ = handle.await;
        }

        // Stop the FutureQueueSource polling task
        if let Some(fq) = self.future_queue_source.write().await.take() {
            fq.stop().await;
        }

        // Note: intentionally keep `retained_position_handles` and do NOT call
        // `source.remove_position_handle()` here. A stopped persistent query
        // still retains its checkpoint on disk for resume via `start_query()`;
        // releasing its handle on stop would allow sibling queries to prune the
        // WAL past this query's checkpoint. Handles are released when the query
        // is removed (`teardown_query`) or reconfigured (`release_persistent_handles`).

        // Use QueryBase common stop behavior to finish shutting down the processor task
        self.base.stop_common().await?;

        self.base
            .set_status(
                ComponentStatus::Stopped,
                Some("Query stopped successfully".to_string()),
            )
            .await;

        Ok(())
    }

    async fn status(&self) -> ComponentStatus {
        self.base.get_status().await
    }

    fn get_config(&self) -> &QueryConfig {
        &self.base.config
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    async fn subscription_count(&self) -> usize {
        self.subscription_tasks.read().await.len()
    }

    async fn subscribe(&self, reaction_id: String) -> Result<QuerySubscriptionResponse> {
        debug!(
            "Reaction '{}' subscribing to query '{}'",
            reaction_id, self.base.config.id
        );

        // Wait until hydrate/bootstrap have finished. Sampling sequence 0 from
        // an uninitialized reconstructed query would persist checkpoint 0 and
        // replay retained history on the next restart.
        self.wait_until_running().await.map_err(|e| {
            anyhow::anyhow!(
                "Query '{}' is not ready for subscriptions: {e}",
                self.base.config.id
            )
        })?;

        // Hold exclusive output_state across head sample and receiver attach
        // so a concurrent dispatch cannot assign-and-publish a sequence in
        // the gap (which Strict recovery would then treat as a hole).
        let state = self.output_state.write().await;
        let as_of_sequence = state.as_of_sequence();
        self.base
            .subscribe(&reaction_id, as_of_sequence)
            .await
            .context("Failed to subscribe to query")
    }

    async fn fetch_snapshot(&self) -> Result<SnapshotResponse, FetchError> {
        // Block until bootstrap is complete (status transitions from Starting to Running).
        // This ensures reactions don't observe a partial result set during initialization.
        self.wait_until_running().await?;

        // Track snapshot fetch invocations
        self.output_metrics.record_snapshot_fetch();

        let state = self.output_state.read().await;
        Ok(SnapshotResponse::new(
            state.clone_results(),
            state.as_of_sequence(),
            self.config_hash,
        )
        .with_output_generation(state.generation()))
    }

    async fn fetch_outbox(&self, after_sequence: u64) -> Result<OutboxResponse, FetchError> {
        // Block until bootstrap is complete — outbox is only populated by live processing.
        self.wait_until_running().await?;

        let state = self.output_state.read().await;
        let results = state
            .fetch_outbox_after(after_sequence)
            .map_err(|mut gap| {
                gap.config_hash = self.config_hash;
                gap
            })?;
        Ok(OutboxResponse {
            latest_sequence: state.as_of_sequence(),
            results,
            config_hash: self.config_hash,
            output_generation: state.generation(),
        })
    }

    async fn output_generation(&self) -> u64 {
        self.output_state.read().await.generation()
    }

    fn output_metrics(&self) -> Option<Arc<QueryOutputMetrics>> {
        Some(self.output_metrics.clone())
    }

    fn is_volatile(&self) -> bool {
        self.index_factory
            .is_volatile_for_query(self.base.config.storage_backend.as_ref())
    }

    async fn release_persistent_handles(&self) {
        // Drop the persistent handles created by the index backend. For a shared
        // backend like RocksDB (one `OptimisticTransactionDB` cloned into every
        // index/store/writer), these are the only backend clones the query still
        // retains after `stop()`; dropping them lets the backend release its
        // exclusive lock. On-disk data is left untouched, so a future reopen of the
        // same path recovers the prior state.

        // Defensive: if the query was never stopped (e.g. left in a terminal Error
        // state), the FutureQueueSource may still hold a clone of the backend future
        // queue. `stop()` normally takes it already, in which case this is a no-op.
        // Take the value out first so the write-lock guard is dropped before the
        // `.await` below (never hold a lock across an await point).
        let future_queue_source = self.future_queue_source.write().await.take();
        if let Some(fq) = future_queue_source {
            fq.stop().await;
        }

        self.retained_position_handles.write().await.clear();
        let source_ids: Vec<String> = self.subscribed_source_ids.write().await.drain(..).collect();
        for source_id in source_ids {
            if let Some(source) = self.source_manager.get_source_instance(&source_id).await {
                source.remove_position_handle(&self.base.config.id).await;
                debug!(
                    "Query '{}' released position handle for source '{}'",
                    self.base.config.id, source_id
                );
            }
        }

        *self.checkpoint_store.write().await = None;
        *self.outbox_writer.write().await = None;
        *self.live_results_writer.write().await = None;
    }
}

pub struct QueryManager {
    instance_id: String,
    source_manager: Arc<SourceManager>,
    index_factory: Arc<crate::indexes::IndexFactory>,
    middleware_registry: Arc<MiddlewareTypeRegistry>,
    log_registry: Arc<ComponentLogRegistry>,
    /// Shared component graph — the single source of truth for component metadata,
    /// state, relationships, runtime instances, AND event history.
    graph: Arc<RwLock<ComponentGraph>>,
    /// Channel sender for routing status updates through the graph update loop.
    /// Managers send transitional states (Starting, Stopping, Reconfiguring) here;
    /// the loop applies them to the graph and records events automatically.
    update_tx: ComponentUpdateSender,
    /// Global default recovery policy. Per-query overrides this; if neither is set,
    /// defaults to `Strict`.
    default_recovery_policy: Option<crate::recovery::RecoveryPolicy>,
    /// Cached query labels extracted at registration time to avoid re-parsing
    /// queries on every `get_graph_schema()` call.
    label_cache: RwLock<HashMap<String, QueryLabels>>,
}

impl QueryManager {
    pub fn new(
        instance_id: impl Into<String>,
        source_manager: Arc<SourceManager>,
        index_factory: Arc<crate::indexes::IndexFactory>,
        middleware_registry: Arc<MiddlewareTypeRegistry>,
        log_registry: Arc<ComponentLogRegistry>,
        graph: Arc<RwLock<ComponentGraph>>,
        update_tx: ComponentUpdateSender,
        default_recovery_policy: Option<crate::recovery::RecoveryPolicy>,
    ) -> Self {
        Self {
            instance_id: instance_id.into(),
            source_manager,
            index_factory,
            middleware_registry,
            log_registry,
            graph,
            update_tx,
            default_recovery_policy,
            label_cache: RwLock::new(HashMap::new()),
        }
    }

    /// Register and provision a new query from the given configuration.
    ///
    /// # Errors
    /// Returns an error if provisioning fails (e.g., invalid config or duplicate ID).
    pub async fn add_query(&self, config: QueryConfig) -> Result<()> {
        self.provision_query(config).await
    }

    pub async fn add_query_without_save(&self, config: QueryConfig) -> Result<()> {
        self.provision_query(config).await
    }

    /// Add a pre-created query instance (for testing)
    pub async fn add_query_instance_for_test(&self, query: Arc<dyn Query>) -> Result<()> {
        let query_id = query.get_config().id.clone();

        // Cache labels from the query config
        let config = query.get_config();
        match LabelExtractor::extract_labels(&config.query, &config.query_language) {
            Ok(labels) => {
                self.label_cache
                    .write()
                    .await
                    .insert(query_id.clone(), labels);
            }
            Err(e) => {
                warn!("Failed to extract labels for test query '{query_id}': {e}");
            }
        }

        let mut graph = self.graph.write().await;
        if graph.has_runtime(&query_id) {
            return Err(anyhow::anyhow!("Query with id '{query_id}' already exists"));
        }
        graph.set_runtime(&query_id, Box::new(query))?;
        Ok(())
    }

    /// Provision a query for runtime — create the DrasiQuery, initialize, and store it.
    ///
    /// This method handles runtime-only operations: creating the DrasiQuery instance,
    /// initializing it with the runtime context, and storing it in the runtime map.
    /// Graph registration (node creation, dependency edges) must be done by the caller
    /// beforehand via `ComponentGraph::register_query()`.
    pub async fn provision_query(&self, config: QueryConfig) -> Result<()> {
        // Cache labels at registration time to avoid re-parsing on every get_graph_schema() call
        match LabelExtractor::extract_labels(&config.query, &config.query_language) {
            Ok(labels) => {
                self.label_cache
                    .write()
                    .await
                    .insert(config.id.clone(), labels);
            }
            Err(e) => {
                warn!("Failed to extract labels for query '{}': {e}", config.id);
            }
        }

        // Create the query instance
        let query = DrasiQuery::new(
            &self.instance_id,
            config.clone(),
            self.source_manager.clone(),
            self.index_factory.clone(),
            self.middleware_registry.clone(),
            self.default_recovery_policy,
        )?;

        // Wire status handle to graph via context (same pattern as Source/Reaction)
        let context = crate::context::QueryRuntimeContext::new(
            &self.instance_id,
            &config.id,
            self.update_tx.clone(),
        );
        query.initialize(context).await;

        let query: Arc<dyn Query> = Arc::new(query);

        let query_id = config.id.clone();
        let should_auto_start = config.auto_start;

        // Store the runtime instance in the graph
        {
            let mut graph = self.graph.write().await;
            graph.set_runtime(&config.id, Box::new(query))?;
        }

        info!("Provisioned query: {} with bootstrap support", config.id);

        // Note: Auto-start is handled by the caller (server.add_query)
        // which has access to the data router for subscriptions
        if should_auto_start {
            info!("Query '{query_id}' is configured for auto-start (will be started by caller)");
        }

        Ok(())
    }

    /// Start a query by ID, subscribing it to its sources and beginning event processing.
    ///
    /// # Errors
    /// Returns an error if the query is not found or the start transition fails.
    pub async fn start_query(&self, id: String) -> Result<()> {
        let query =
            crate::managers::lifecycle_helpers::get_runtime::<Arc<dyn Query>>(&self.graph, &id)
                .await
                .ok_or_else(|| {
                    anyhow::Error::new(crate::managers::ComponentNotFoundError::new("query", &id))
                })?;

        crate::managers::lifecycle_helpers::start_component(&self.graph, &id, "query", &query).await
    }

    /// Stop a running, starting, or failed query by ID, releasing its active
    /// subscriptions and processing tasks.
    ///
    /// Unlike a direct [`Query::stop`] call, this managed command rejects an
    /// already stopped query through the component graph's transition validation.
    ///
    /// # Errors
    /// Returns an error if the query is not found or the stop transition fails.
    pub async fn stop_query(&self, id: String) -> Result<()> {
        let query =
            crate::managers::lifecycle_helpers::get_runtime::<Arc<dyn Query>>(&self.graph, &id)
                .await
                .ok_or_else(|| {
                    anyhow::Error::new(crate::managers::ComponentNotFoundError::new("query", &id))
                })?;

        crate::managers::lifecycle_helpers::stop_component(&self.graph, &id, "query", &query).await
    }

    /// Return the current lifecycle status of the query with the given ID.
    ///
    /// # Errors
    /// Returns an error if the query is not found in the component graph.
    pub async fn get_query_status(&self, id: String) -> Result<ComponentStatus> {
        crate::managers::lifecycle_helpers::get_component_status(&self.graph, &id, "Query").await
    }

    /// Get a query instance for subscription by reactions
    /// Returns Arc<dyn Query> which reactions can use to subscribe to query results
    pub async fn get_query_instance(&self, query_id: &str) -> Result<Arc<dyn Query>, String> {
        let graph = self.graph.read().await;
        if let Some(query) = graph.get_runtime::<Arc<dyn Query>>(query_id) {
            Ok(Arc::clone(query))
        } else {
            Err(format!(
                "Query '{query_id}' not found. Available queries can be listed using list_queries()."
            ))
        }
    }

    /// Retrieve the full runtime descriptor for a query, including its status and configuration.
    ///
    /// # Errors
    /// Returns an error if the query is not found.
    pub async fn get_query(&self, id: String) -> Result<QueryRuntime> {
        let graph = self.graph.read().await;
        let query = graph.get_runtime::<Arc<dyn Query>>(&id).cloned();

        if let Some(query) = query {
            let status = graph
                .get_component(&id)
                .map(|n| n.status)
                .unwrap_or(ComponentStatus::Stopped);
            let config = query.get_config();
            let error_message = match &status {
                ComponentStatus::Error => graph.get_last_error(&id),
                _ => None,
            };
            drop(graph);
            let runtime = QueryRuntime {
                id: config.id.clone(),
                query: config.query.clone(),
                status,
                error_message,
                source_subscriptions: config.sources.clone(),
                joins: config.joins.clone(),
            };
            Ok(runtime)
        } else {
            Err(crate::managers::ComponentNotFoundError::new("query", &id).into())
        }
    }

    /// Update a query by replacing it with a new configuration.
    ///
    /// Flow: validate exists → validate status → set Reconfiguring via graph →
    /// stop if running/starting/failed → wait for stopped → provision new →
    /// replace runtime (if still exists) → restart if was running.
    /// Graph node, edges, and event history are preserved.
    pub async fn update_query(&self, id: String, new_config: QueryConfig) -> Result<()> {
        let old_query = {
            let graph = self.graph.read().await;
            graph.get_runtime::<Arc<dyn Query>>(&id).cloned()
        };

        if let Some(old_query) = old_query {
            // Verify the new config has the same ID
            if new_config.id != id {
                return Err(anyhow::anyhow!(
                    "New query ID '{}' does not match existing query ID '{}'",
                    new_config.id,
                    id
                ));
            }

            // `reconfigure_component` stops the old runtime first. After that
            // stop, drop its persistent index handles (e.g. RocksDB) before
            // `provision_query` re-opens the same path. `stop()` keeps those
            // handles so in-process resume can hydrate; reconfigure must
            // release them or the new start fails with a process-exclusive lock.
            let old_query_for_release = old_query.clone();
            crate::managers::lifecycle_helpers::reconfigure_component::<Arc<dyn Query>, _, _, _>(
                &self.graph,
                &id,
                "query",
                &old_query,
                || async {},
                || async {
                    old_query_for_release.release_persistent_handles().await;
                    self.provision_query(new_config).await
                },
                || self.start_query(id.clone()),
            )
            .await
        } else {
            Err(crate::managers::ComponentNotFoundError::new("query", &id).into())
        }
    }

    /// Teardown a query's runtime state — stop and remove from runtime map.
    ///
    /// This method handles runtime-only operations. Graph deregistration
    /// (node removal, edge cleanup) must be done by the caller afterwards via
    /// `ComponentGraph::deregister()`.
    ///
    /// The caller should validate dependencies via `graph.can_remove()` before calling this.
    pub async fn teardown_query(&self, id: String) -> Result<()> {
        // Before teardown: grab the query config to determine if persistent
        // state cleanup is needed. After teardown_component, the runtime is
        // removed from the graph and we can no longer inspect it.
        let query_config = {
            let graph = self.graph.read().await;
            graph
                .get_runtime::<Arc<dyn Query>>(&id)
                .map(|q| q.get_config().clone())
        };

        self.label_cache.write().await.remove(&id);
        crate::managers::lifecycle_helpers::teardown_component::<Arc<dyn Query>, _, _>(
            &self.graph,
            &id,
            "query",
            ComponentType::Query,
            &self.instance_id,
            &self.log_registry,
            false,
            || async {},
        )
        .await?;

        // Release position handles on every subscribed source now that the
        // query is being removed (not merely paused), so sources can advance
        // their min-watermark past this removed query.
        if let Some(ref config) = query_config {
            for sub in &config.sources {
                if let Some(source) = self
                    .source_manager
                    .get_source_instance(&sub.source_id)
                    .await
                {
                    source.remove_position_handle(&id).await;
                }
            }
        }

        // After teardown: clear persistent indexes, checkpoints, outbox, live
        // results, and result sequence so a future query with the same ID starts
        // at sequence 0. Only needed for persistent backends. `stop_query` does
        // not take this path because in-process resume/hydration must keep the
        // prior output (sequences continue at N+1).
        // Resolve the effective backend the same way as start-up so that queries
        // relying on the instance-wide default backend are also cleaned up.
        if let Some(config) = query_config {
            if let Some(backend_ref) = config
                .storage_backend
                .as_ref()
                .or_else(|| self.index_factory.default_backend())
            {
                if !self.index_factory.is_volatile(backend_ref) {
                    info!(
                        "Query '{id}' removed — clearing persistent indexes, checkpoints, and output"
                    );
                    let created = self
                        .index_factory
                        .build(backend_ref, &id)
                        .await
                        .with_context(|| {
                            format!("Query '{id}' failed to build indexes for cleanup on removal")
                        })?;
                    let session = SessionGuard::begin(created.set.session_control.clone())
                        .await
                        .with_context(|| {
                            format!("Query '{id}' failed to begin session for removal cleanup")
                        })?;
                    // Mark reset-in-progress before touching indexes. A mid-clear
                    // failure (e.g. archive after element) is not rolled back by
                    // RocksDB session abort; the next start must finish the wipe
                    // instead of resuming old checkpoints against a half-empty graph.
                    if let Some(checkpoint_store) = &created.checkpoint_store {
                        let current_hash = super::compute_config_hash(&config);
                        checkpoint_store
                            .write_config_hash(output_reset_in_progress_hash(current_hash))
                            .await
                            .with_context(|| {
                                format!(
                                    "Query '{id}' failed to persist removal reset-in-progress marker"
                                )
                            })?;
                    }
                    clear_persistent_indexes(
                        &id,
                        &Some(created.set.element_index),
                        &Some(created.set.archive_index),
                        &Some(created.set.result_index),
                        &Some(created.set.future_queue),
                    )
                    .await
                    .with_context(|| {
                        format!("Query '{id}' failed to clear persistent indexes on removal")
                    })?;

                    if let Some(checkpoint_store) = created.checkpoint_store {
                        checkpoint_store
                            .clear_checkpoints()
                            .await
                            .with_context(|| {
                                format!("Query '{id}' failed to clear checkpoints on removal")
                            })?;
                        let stores = DurableOutputStores {
                            checkpoint_store: checkpoint_store.clone(),
                            outbox_writer: created.outbox_writer.clone(),
                            live_results_writer: created.live_results_writer.clone(),
                        };
                        let generation = stores
                            .checkpoint_store
                            .read_output_generation(&id)
                            .await
                            .with_context(|| {
                                format!("Query '{id}' failed to read output generation on removal")
                            })?
                            .unwrap_or(0)
                            .saturating_add(1);
                        wipe_durable_output(&id, &stores, generation)
                            .await
                            .with_context(|| {
                                format!("Query '{id}' failed to wipe durable output on removal")
                            })?;
                    } else {
                        if let Some(writer) = &created.outbox_writer {
                            writer.clear(&id).await.with_context(|| {
                                format!("Query '{id}' failed to clear outbox on removal")
                            })?;
                        }
                        if let Some(writer) = &created.live_results_writer {
                            writer.clear(&id).await.with_context(|| {
                                format!("Query '{id}' failed to clear live results on removal")
                            })?;
                        }
                    }

                    session.commit().await.with_context(|| {
                        format!("Query '{id}' failed to commit removal cleanup session")
                    })?;
                }
            }
        }

        Ok(())
    }

    /// Release persistent index-backend handles for every query runtime, without
    /// deleting any on-disk data.
    ///
    /// Intended for permanent shutdown ([`crate::DrasiLib::shutdown`]). Persistent
    /// backends such as RocksDB hold a process-exclusive lock on their data directory
    /// until every clone of their shared handle is dropped; queries retain some of
    /// those handles for their whole lifetime, so without this they are only freed
    /// when the entire `DrasiLib` is dropped. Clearing them here lets the backend
    /// release its lock while leaving persisted state intact for a future reopen.
    ///
    /// Callers should stop components first so the transient handles held by
    /// per-query tasks are already dropped by the time this runs.
    pub async fn release_all_persistent_handles(&self) {
        let query_ids: Vec<String> = self
            .list_queries()
            .await
            .into_iter()
            .map(|(id, _status)| id)
            .collect();

        for id in query_ids {
            match self.get_query_instance(&id).await {
                Ok(query) => query.release_persistent_handles().await,
                Err(e) => warn!(
                    "Failed to release persistent index handles for query '{id}' during \
                     shutdown: {e}. A persistent backend may keep its exclusive lock held."
                ),
            }
        }
    }

    /// List all registered queries with their current lifecycle status.
    pub async fn list_queries(&self) -> Vec<(String, ComponentStatus)> {
        crate::managers::lifecycle_helpers::list_components(&self.graph, &ComponentKind::Query)
            .await
    }

    pub async fn get_query_config(&self, id: &str) -> Option<QueryConfig> {
        let graph = self.graph.read().await;
        graph
            .get_runtime::<Arc<dyn Query>>(id)
            .map(|q| q.get_config().clone())
    }

    /// Return all cached query labels as (query_id, labels) pairs.
    ///
    /// Labels are extracted at query registration time and cached to avoid
    /// re-parsing the query string on every `get_graph_schema()` call.
    pub async fn get_all_query_labels(&self) -> Vec<(String, QueryLabels)> {
        self.label_cache
            .read()
            .await
            .iter()
            .map(|(id, labels)| (id.clone(), labels.clone()))
            .collect()
    }

    pub async fn get_query_results(&self, id: &str) -> Result<Vec<serde_json::Value>> {
        let query = {
            let graph = self.graph.read().await;
            graph.get_runtime::<Arc<dyn Query>>(id).cloned()
        };

        if let Some(query) = query {
            // Check if the query is running
            let status = query.status().await;
            if status != ComponentStatus::Running {
                return Err(anyhow::anyhow!("Query '{id}' is not running"));
            }

            let snapshot = query
                .fetch_snapshot()
                .await
                .map_err(|e| anyhow::anyhow!("Failed to fetch snapshot: {e}"))?;
            Ok(snapshot.to_vec())
        } else {
            Err(crate::managers::ComponentNotFoundError::new("query", id).into())
        }
    }

    /// Start all queries that are configured for auto-start.
    ///
    /// # Errors
    /// Returns an error if any query fails to start.
    pub async fn start_all(&self) -> Result<()> {
        crate::managers::lifecycle_helpers::start_all_components::<Arc<dyn Query>, _, _>(
            &self.graph,
            &ComponentKind::Query,
            "query",
            |q| q.get_config().auto_start,
            |id, query| async move {
                // Validate and apply Starting transition atomically through the graph
                {
                    let mut graph = self.graph.write().await;
                    graph.validate_and_transition(
                        &id,
                        ComponentStatus::Starting,
                        Some("Starting query".to_string()),
                    )?;
                }

                if let Err(e) = query.start().await {
                    let mut graph = self.graph.write().await;
                    let _ = graph.validate_and_transition(
                        &id,
                        ComponentStatus::Error,
                        Some(format!("Start failed: {e}")),
                    );
                    return Err(e);
                }
                Ok(())
            },
        )
        .await
    }

    /// Stop all running, starting, or failed queries.
    ///
    /// # Errors
    /// Returns an error listing any queries that failed to stop.
    pub async fn stop_all(&self) -> Result<()> {
        let query_ids: Vec<String> = {
            let graph = self.graph.read().await;
            graph
                .list_by_kind(&ComponentKind::Query)
                .iter()
                .map(|(id, _)| id.clone())
                .collect()
        };

        let mut failed_queries = Vec::new();

        for id in query_ids {
            let is_active = {
                let graph = self.graph.read().await;
                graph
                    .get_component(&id)
                    .map(|n| is_valid_transition(&n.kind, &n.status, &ComponentStatus::Stopping))
                    .unwrap_or(false)
            };

            if is_active {
                if let Err(e) = self.stop_query(id.clone()).await {
                    log_component_error("Query", &id, &e.to_string());
                    failed_queries.push((id, e.to_string()));
                }
            }
        }

        if !failed_queries.is_empty() {
            let error_msg = failed_queries
                .iter()
                .map(|(id, err)| format!("{id}: {err}"))
                .collect::<Vec<_>>()
                .join(", ");
            Err(anyhow::anyhow!("Failed to stop some queries: {error_msg}"))
        } else {
            Ok(())
        }
    }

    /// Record a component event — delegates to the graph's centralized event history.
    pub async fn record_event(&self, event: ComponentEvent) {
        let mut graph = self.graph.write().await;
        graph.record_event(event);
    }

    /// Get events for a specific query.
    ///
    /// Returns events in chronological order (oldest first).
    pub async fn get_query_events(&self, id: &str) -> Vec<ComponentEvent> {
        self.graph.read().await.get_events(id)
    }

    /// Get all events across all queries.
    ///
    /// Returns events sorted by timestamp (oldest first).
    pub async fn get_all_events(&self) -> Vec<ComponentEvent> {
        let graph = self.graph.read().await;
        graph
            .get_all_events()
            .into_iter()
            .filter(|e| e.component_type == ComponentType::Query)
            .collect()
    }

    /// Subscribe to live logs for a query.
    ///
    /// Returns the log history and a broadcast receiver for new logs.
    /// Returns None if the query doesn't exist.
    pub async fn subscribe_logs(
        &self,
        id: &str,
    ) -> Option<(
        Vec<crate::managers::LogMessage>,
        tokio::sync::broadcast::Receiver<crate::managers::LogMessage>,
    )> {
        // Verify the query exists in the graph
        {
            let graph = self.graph.read().await;
            if !graph.has_runtime(id) {
                return None;
            }
        }

        let log_key = ComponentLogKey::new(&self.instance_id, ComponentType::Query, id);
        Some(self.log_registry.subscribe_by_key(&log_key).await)
    }

    /// Subscribe to live events for a query.
    ///
    /// Returns the event history and a broadcast receiver for new events.
    /// Returns None if the query doesn't exist.
    pub async fn subscribe_events(
        &self,
        id: &str,
    ) -> Option<(
        Vec<ComponentEvent>,
        tokio::sync::broadcast::Receiver<ComponentEvent>,
    )> {
        let graph = self.graph.read().await;
        if !graph.has_runtime(id) {
            return None;
        }
        graph.subscribe_events(id)
    }
}

#[async_trait]
impl crate::reactions::QueryProvider for QueryManager {
    async fn get_query_instance(&self, id: &str) -> Result<Arc<dyn Query>> {
        self.get_query_instance(id)
            .await
            .map_err(|e| anyhow::anyhow!(e))
    }
}
