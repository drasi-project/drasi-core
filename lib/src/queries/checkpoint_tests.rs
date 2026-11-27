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

//! End-to-end tests for the EventSequence / SourcePosition checkpoint separation.
//!
//! These tests validate:
//! - Source position bytes flow through the full pipeline (source → query → result index)
//! - Checkpoints are correctly persisted after query processing
//! - On restart, the source receives the correct `resume_from` position bytes
//! - Sequence numbers are monotonically assigned by the framework
//! - Multiple sources feeding one query keep isolated checkpoints

#[cfg(test)]
mod tests {
    use bytes::Bytes;
    use drasi_core::in_memory_index::in_memory_checkpoint_store::InMemoryCheckpointStore;
    use drasi_core::in_memory_index::{
        in_memory_element_index::InMemoryElementIndex, in_memory_future_queue::InMemoryFutureQueue,
        in_memory_live_results_writer::InMemoryLiveResultsWriter,
        in_memory_outbox_writer::InMemoryOutboxWriter, in_memory_result_index::InMemoryResultIndex,
    };
    use drasi_core::interface::{
        CheckpointStore, CreatedIndexes, ElementArchiveIndex, ElementIndex, IndexJoin, IndexSet,
        NoOpSessionControl, OutboxWriter,
    };
    use drasi_core::models::{ElementTimestamp, TimestampRange};
    use std::sync::Arc;
    use tokio::sync::RwLock;

    use crate::channels::*;
    use crate::computation::v1::{
        query_reset_key, ComponentBatch, ComputationQueryLanguage, ContinuousQueryDefinition,
        QueryExecutionSettings, StreamId, QUERY_CONFIGURATION,
    };
    use crate::config::{QueryConfig, QueryInputConfig, QueryLanguage};
    use crate::sources::base::{SourceBase, SourceBaseParams};
    use crate::sources::Source;
    use drasi_core::middleware::MiddlewareTypeRegistry;

    // ========================================================================
    // Test source that uses SourceBase and records resume_from
    // ========================================================================

    /// A test source that:
    /// - Uses `SourceBase` for dispatching (so framework assigns sequence)
    /// - Records the `resume_from` bytes received on each subscribe call
    /// - Allows injecting events with `source_position` set
    /// - Optionally returns a position_handle for tracking confirmed positions
    struct CheckpointTestSource {
        base: SourceBase,
        /// Stores all resume_from values received during subscribe calls
        received_resume_from: Arc<RwLock<Vec<Option<Bytes>>>>,
        /// Whether to provide a position_handle on subscribe
        provide_position_handle: bool,
        /// The position handle (shared with query manager after subscribe)
        position_handle: Arc<std::sync::atomic::AtomicU64>,
    }

    impl CheckpointTestSource {
        fn new(
            name: drasi_core_types::ComponentName,
        ) -> anyhow::Result<crate::test_helpers::creation::SourceFixture<Self>> {
            Ok(crate::test_helpers::creation::SourceFixture::new(
                name,
                true,
                Self::from_id,
            ))
        }

        fn from_id(id: drasi_core_types::ComponentId) -> anyhow::Result<Self> {
            let base = SourceBase::new(SourceBaseParams::new(id))?;
            Ok(Self {
                base,
                received_resume_from: Arc::new(RwLock::new(Vec::new())),
                provide_position_handle: false,
                position_handle: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            })
        }

        fn with_position_handle(mut self) -> Self {
            self.provide_position_handle = true;
            self
        }

        /// Inject a change event with optional source_position bytes.
        async fn inject_change_with_position(
            &self,
            change: drasi_core::models::SourceChange,
            position: Option<Bytes>,
        ) -> anyhow::Result<()> {
            let mut draft = SourceEventWrapper::new(
                self.base.get_id().clone(),
                SourceEvent::Change(change),
                chrono::Utc::now(),
                self.base.next_sequence(),
            );
            if let Some(pos) = position {
                draft.set_source_position(pos);
            }
            self.base.dispatch_event(draft).await
        }

        /// Get all resume_from values received during subscribe calls
        async fn get_resume_from_history(&self) -> Vec<Option<Bytes>> {
            self.received_resume_from.read().await.clone()
        }

        /// Get the current value of the position handle
        fn get_position_handle_value(&self) -> u64 {
            self.position_handle
                .load(std::sync::atomic::Ordering::Acquire)
        }
    }

    impl crate::test_helpers::creation::SourceFixture<CheckpointTestSource> {
        fn with_position_handle(self) -> Self {
            self.map(CheckpointTestSource::with_position_handle)
        }
    }

    #[async_trait::async_trait]
    impl Source for CheckpointTestSource {
        fn id(&self) -> &drasi_core_types::ComponentId {
            self.base.get_id()
        }

        fn type_name(&self) -> &str {
            "checkpoint-test"
        }

        fn properties(&self) -> std::collections::HashMap<String, serde_json::Value> {
            std::collections::HashMap::new()
        }

        fn auto_start(&self) -> bool {
            self.base.get_auto_start()
        }

        async fn start(&self) -> anyhow::Result<()> {
            self.base
                .set_status(ComponentStatus::Starting, Some("Starting".to_string()))
                .await;
            self.base
                .set_status(ComponentStatus::Running, Some("Running".to_string()))
                .await;
            Ok(())
        }

        async fn stop(&self) -> anyhow::Result<()> {
            self.base
                .set_status(ComponentStatus::Stopping, Some("Stopping".to_string()))
                .await;
            self.base
                .set_status(ComponentStatus::Stopped, Some("Stopped".to_string()))
                .await;
            Ok(())
        }

        async fn status(&self) -> ComponentStatus {
            self.base.status_handle().get_status().await
        }

        async fn subscribe(
            &self,
            settings: crate::config::SourceSubscriptionSettings,
        ) -> anyhow::Result<SubscriptionResponse> {
            // Record the resume_from for test assertions
            self.received_resume_from
                .write()
                .await
                .push(settings.resume_from.clone());

            let receiver = self.base.create_streaming_receiver().await?;
            Ok(SubscriptionResponse {
                query_id: settings.query_id,
                source_id: self.id().clone(),
                receiver,
                bootstrap_receiver: None,
                position_handle: if self.provide_position_handle {
                    Some(self.position_handle.clone())
                } else {
                    None
                },
                bootstrap_result_receiver: None,
            })
        }

        fn as_any(&self) -> &dyn std::any::Any {
            self
        }

        async fn bind_runtime_context(&self, context: crate::context::SourceRuntimeContext) {
            self.base.bind_runtime_context(context).await;
        }
    }

    // ========================================================================
    // Test infrastructure helpers
    // ========================================================================

    fn create_query_config(
        id: drasi_core_types::ComponentName,
        sources: Vec<crate::ComponentName>,
    ) -> QueryConfig {
        QueryConfig {
            id: None,
            name: id,
            query: "MATCH (n:Person) RETURN n.name".to_string(),
            query_language: QueryLanguage::Cypher,
            middleware: vec![],
            inputs: sources
                .into_iter()
                .map(|source_id| QueryInputConfig {
                    enable_bootstrap: None,
                    nodes: vec![],
                    relations: vec![],
                    component: crate::config::ComponentReference::by_name(source_id),
                    pipeline: vec![],
                    port: None,
                })
                .collect(),
            auto_start: true,
            joins: None,
            enable_bootstrap: false,
            priority_queue_capacity: None,
            dispatch_buffer_capacity: None,
            dispatch_mode: None,
            storage_backend: None,
            recovery_policy: None,
            outbox_capacity: 1000,
            bootstrap_timeout_secs: 300,
            result: Default::default(),
            bootstrap_provider: None,
        }
    }

    async fn create_test_env() -> (
        Arc<crate::test_helpers::managers::QueryManager>,
        Arc<crate::test_helpers::managers::SourceManager>,
        crate::component_graph::ComponentGraphView,
    ) {
        let index_factory = Arc::new(crate::indexes::IndexFactory::new(
            vec![],
            std::collections::HashMap::new(),
        ));
        let middleware_registry = Arc::new(MiddlewareTypeRegistry::new());

        let core =
            crate::test_helpers::managers::core(index_factory, middleware_registry, None).await;
        (
            Arc::new(crate::test_helpers::managers::QueryManager(core.clone())),
            Arc::new(crate::test_helpers::managers::SourceManager(core.clone())),
            core.component_graph(),
        )
    }

    async fn add_source(
        source_manager: &crate::test_helpers::managers::SourceManager,
        _graph: &crate::component_graph::ComponentGraphView,
        source: crate::test_helpers::creation::SourceFixture<impl Source + 'static>,
    ) -> anyhow::Result<crate::ComponentId> {
        let name = source.name().clone();
        source_manager.add(source).await?;
        Ok(source_manager.get_source_by_name(&name).await?.id)
    }

    async fn add_query(
        manager: &crate::test_helpers::managers::QueryManager,
        _graph: &crate::component_graph::ComponentGraphView,
        config: QueryConfig,
    ) -> anyhow::Result<crate::ComponentId> {
        let name = config.name.clone();
        manager.declare(config).await?;
        Ok(manager.0.component_by_name(&name)?.id().clone())
    }

    // ========================================================================
    // Tests
    // ========================================================================

    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_future_wakeup_bypasses_source_checkpoint_dedup() {
        use std::time::Duration;

        for source_name in ["ordinary-source", "__future_queue__"] {
            let source_name = crate::ComponentName::try_new(source_name).unwrap();
            let (query_manager, source_manager, graph) = create_test_env().await;
            let mut event_rx = graph.subscribe().unwrap();
            let source = CheckpointTestSource::new(source_name.clone())
                .unwrap()
                .with_position_handle();
            let source = source.map(|source| {
                source.base.set_next_sequence(100_000);
                source
            });
            add_source(&source_manager, &graph, source).await.unwrap();
            source_manager
                .start_source_by_name(&source_name)
                .await
                .unwrap();
            crate::test_helpers::wait_for_component_status_by_name(
                &mut event_rx,
                &graph,
                &source_name,
                ComponentStatus::Running,
                Duration::from_secs(5),
            )
            .await;

            let query_name = crate::ComponentName::try_new("future-checkpoint-query").unwrap();
            let mut config = create_query_config(query_name.clone(), vec![source_name.clone()]);
            config.query = "MATCH (n:Person) \
                WHERE drasi.trueFor(n.name = 'ready', duration({ milliseconds: 100 })) \
                RETURN n.name AS name"
                .to_string();
            add_query(&query_manager, &graph, config).await.unwrap();
            query_manager
                .start_query_by_name(&query_name)
                .await
                .unwrap();
            crate::test_helpers::wait_for_component_status_by_name(
                &mut event_rx,
                &graph,
                &query_name,
                ComponentStatus::Running,
                Duration::from_secs(5),
            )
            .await;

            let query = query_manager
                .get_query_instance_by_name(&query_name)
                .await
                .unwrap();
            let mut subscription = query
                .subscribe(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000036d")
                        .expect("fixture UUID"),
                )
                .await
                .unwrap();
            let source_instance = source_manager
                .get_source_instance_by_name(&source_name)
                .await
                .unwrap();
            let source = source_instance
                .as_any()
                .downcast_ref::<CheckpointTestSource>()
                .unwrap();
            let change = drasi_core::models::SourceChange::Insert {
                element: drasi_core::models::Element::Node {
                    metadata: drasi_core::models::ElementMetadata {
                        reference: drasi_core::models::ElementReference::new(
                            source_name.as_str(),
                            "person",
                        ),
                        labels: Arc::new([Arc::from("Person")]),
                        effective_from: chrono::Utc::now().timestamp_millis() as u64,
                    },
                    properties: drasi_core::models::ElementPropertyMap::from(
                        serde_json::json!({"name": "ready"}),
                    ),
                },
            };
            source
                .inject_change_with_position(change, None)
                .await
                .unwrap();

            let wakeup = tokio::time::timeout(Duration::from_secs(3), async {
                loop {
                    let result = subscription.receiver.recv().await.unwrap();
                    if result.results.iter().any(|diff| {
                        matches!(diff, ResultDiff::Add { data, .. } if data["name"] == "ready")
                    }) {
                        break;
                    }
                }
            })
            .await;
            let confirmed_sequence = source.get_position_handle_value();
            query_manager.stop_query_by_name(&query_name).await.unwrap();
            source_manager
                .stop_source_by_name(&source_name)
                .await
                .unwrap();

            assert!(
                wakeup.is_ok(),
                "future wakeup suppressed for source {source_name}"
            );
            assert_eq!(
                confirmed_sequence, 100_001,
                "future wakeups must not advance the source checkpoint"
            );
        }
    }

    /// Test that the framework assigns monotonically increasing sequence numbers
    /// to events dispatched through SourceBase, independent of source_position.
    #[tokio::test]
    async fn test_sequence_assignment_monotonic() {
        let source = CheckpointTestSource::from_id(crate::config::ComponentId::generate()).unwrap();
        let (update_tx, _update_rx) = tokio::sync::mpsc::channel(16);
        source
            .bind_runtime_context(crate::context::SourceRuntimeContext {
                instance_id: "test".to_string(),
                source_id: source.id().clone(),
                update_tx: update_tx.into(),
                state_store: None,
                identity_provider: None,
                wal_provider: None,
                resource_observer: None,
                log_binding: None,
            })
            .await;
        source.start().await.unwrap();

        // Subscribe to get events
        let settings = crate::config::SourceSubscriptionSettings {
            source_id: source.id().clone(),
            enable_bootstrap: false,
            query_id: drasi_core_types::ComponentId::try_new(
                "00000000-0000-0000-0000-00000000002b",
            )
            .expect("fixture UUID"),
            nodes: std::collections::HashSet::new(),
            relations: std::collections::HashSet::new(),
            resume_from: None,
            resume_sequence: None,
            request_position_handle: false,
        };
        let sub = source.subscribe(settings).await.unwrap();
        let mut receiver = sub.receiver;

        // Inject 3 events with different positions
        let positions =
            vec![Some(Bytes::from_static(b"pos-A")), Some(Bytes::from_static(b"pos-B")), None];

        for (i, pos) in positions.into_iter().enumerate() {
            let change = drasi_core::models::SourceChange::Insert {
                element: drasi_core::models::Element::Node {
                    metadata: drasi_core::models::ElementMetadata {
                        reference: drasi_core::models::ElementReference::new(
                            "src",
                            &format!("n{i}"),
                        ),
                        labels: Arc::new([Arc::from("Person")]),
                        effective_from: 1000 + i as u64,
                    },
                    properties: drasi_core::models::ElementPropertyMap::new(),
                },
            };
            source
                .inject_change_with_position(change, pos)
                .await
                .unwrap();
        }

        // Receive events and verify monotonic sequences
        let mut sequences = Vec::new();
        for _ in 0..3 {
            let event = receiver.recv().await.unwrap();
            sequences.push(event.sequence);
        }

        // Sequences should be 1, 2, 3 (monotonically increasing, starting at 1)
        assert_eq!(sequences, vec![1, 2, 3]);
    }

    /// Test that source_position bytes attached to events survive the
    /// full dispatch pipeline and are accessible on the receiving end.
    #[tokio::test]
    async fn test_source_position_preserved_through_dispatch() {
        let source = CheckpointTestSource::from_id(crate::config::ComponentId::generate()).unwrap();
        let (update_tx, _update_rx) = tokio::sync::mpsc::channel(16);
        source
            .bind_runtime_context(crate::context::SourceRuntimeContext {
                instance_id: "test".to_string(),
                source_id: drasi_core_types::ComponentId::try_new(
                    "00000000-0000-0000-0000-0000000001fb",
                )
                .expect("fixture UUID"),
                update_tx: update_tx.into(),
                state_store: None,
                identity_provider: None,
                wal_provider: None,
                resource_observer: None,
                log_binding: None,
            })
            .await;
        source.start().await.unwrap();

        let settings = crate::config::SourceSubscriptionSettings {
            source_id: drasi_core_types::ComponentId::try_new(
                "00000000-0000-0000-0000-0000000001fb",
            )
            .expect("fixture UUID"),
            enable_bootstrap: false,
            query_id: drasi_core_types::ComponentId::try_new(
                "00000000-0000-0000-0000-00000000002b",
            )
            .expect("fixture UUID"),
            nodes: std::collections::HashSet::new(),
            relations: std::collections::HashSet::new(),
            resume_from: None,
            resume_sequence: None,
            request_position_handle: false,
        };
        let sub = source.subscribe(settings).await.unwrap();
        let mut receiver = sub.receiver;

        // Inject event with a 20-byte MSSQL-like position
        let mssql_pos = Bytes::from([0xDE, 0xAD, 0xBE, 0xEF].repeat(5));
        let change = drasi_core::models::SourceChange::Insert {
            element: drasi_core::models::Element::Node {
                metadata: drasi_core::models::ElementMetadata {
                    reference: drasi_core::models::ElementReference::new("src", "node1"),
                    labels: Arc::new([Arc::from("Item")]),
                    effective_from: 2000,
                },
                properties: drasi_core::models::ElementPropertyMap::new(),
            },
        };
        source
            .inject_change_with_position(change, Some(mssql_pos.clone()))
            .await
            .unwrap();

        let event = receiver.recv().await.unwrap();
        assert_eq!(event.source_position, Some(mssql_pos));
    }

    /// Test the full end-to-end checkpoint persistence:
    /// source emits events with position → query processes → checkpoint persisted → restart → resume_from received.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_checkpoint_persistence_end_to_end() {
        let (query_manager, source_manager, graph) = create_test_env().await;

        // Subscribe to graph events BEFORE adding components
        let mut event_rx = graph.subscribe().unwrap();

        // Create and register source
        let source = CheckpointTestSource::new(
            drasi_core_types::ComponentName::try_new("e2e-source").expect("fixture component name"),
        )
        .unwrap();
        add_source(&source_manager, &graph, source).await.unwrap();

        // Start source
        source_manager
            .start_source_by_name(
                &drasi_core_types::ComponentName::try_new("e2e-source")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("e2e-source").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        // Create query subscribed to this source
        let config = create_query_config(
            drasi_core_types::ComponentName::try_new("e2e-query").expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("e2e-source")
                .expect("fixture component name")],
        );
        add_query(&query_manager, &graph, config).await.unwrap();

        // Start the query
        query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("e2e-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("e2e-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        // Give the processor task time to be ready
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        // Get source instance to inject events
        let source_instance = source_manager
            .get_source_instance_by_name(
                &drasi_core_types::ComponentName::try_new("e2e-source")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        let test_source = source_instance
            .as_any()
            .downcast_ref::<CheckpointTestSource>()
            .unwrap();

        // Inject events with position bytes
        let cosmos_position = Bytes::from(b"cosmos-resume-token-abc123xyz".to_vec());
        let change = drasi_core::models::SourceChange::Insert {
            element: drasi_core::models::Element::Node {
                metadata: drasi_core::models::ElementMetadata {
                    reference: drasi_core::models::ElementReference::new("e2e-source", "person1"),
                    labels: Arc::new([Arc::from("Person")]),
                    effective_from: 1000,
                },
                properties: drasi_core::models::ElementPropertyMap::from(
                    vec![(
                        "name".to_string(),
                        drasi_core::evaluation::variable_value::VariableValue::String(
                            "Alice".to_string(),
                        ),
                    )]
                    .into_iter()
                    .collect::<std::collections::BTreeMap<_, _>>(),
                ),
            },
        };
        test_source
            .inject_change_with_position(change, Some(cosmos_position.clone()))
            .await
            .unwrap();

        // Allow time for the query to process the event and persist the checkpoint
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        // Stop the query
        query_manager
            .stop_query_by_name(
                &drasi_core_types::ComponentName::try_new("e2e-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("e2e-query").expect("fixture component name"),
            ComponentStatus::Stopped,
            std::time::Duration::from_secs(5),
        )
        .await;

        // Restart the query — it should read the checkpoint and pass resume_from to source
        query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("e2e-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("e2e-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        // Check what the source received as resume_from on the second subscribe.
        // With in-memory backends (no storage_backend configured), checkpoint recovery
        // is NOT propagated to subscription settings because the element index is
        // volatile. The query must re-bootstrap against fresh graph state.
        let resume_history = test_source.get_resume_from_history().await;
        assert!(
            resume_history.len() >= 2,
            "Expected at least 2 subscribe calls, got {}",
            resume_history.len()
        );
        assert_eq!(
            resume_history[0], None,
            "First subscribe should have no resume_from"
        );
        assert_eq!(
            resume_history[1], None,
            "Second subscribe should have no resume_from (in-memory backend, needs re-bootstrap)"
        );

        // However, the checkpoint SHOULD still be stored in the checkpoint store.
        // Verify by reading it directly.
        let query_instance = query_manager
            .get_query_instance_by_name(
                &drasi_core_types::ComponentName::try_new("e2e-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        let cp_store = crate::test_helpers::checkpoints::query(&query_instance)
            .get_checkpoint_store()
            .await;
        if let Some(store) = cp_store {
            let checkpoints = store.read_all_checkpoints().await.unwrap();
            if let Some(cp) = checkpoints.get(&drasi_core_types::CheckpointKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001fc")
                    .expect("fixture UUID"),
            )) {
                assert_eq!(
                    cp.source_position.as_ref(),
                    Some(&cosmos_position),
                    "Checkpoint store should contain the persisted position"
                );
            }
        }
    }

    /// Test that checkpoint persistence works with the in-memory checkpoint store directly.
    /// This is a focused unit test that doesn't require the full query manager pipeline.
    #[tokio::test]
    async fn test_in_memory_checkpoint_various_sizes() {
        let store = InMemoryCheckpointStore::new();

        // Postgres-like: 8 bytes (WAL LSN)
        let pg_pos = Bytes::copy_from_slice(&42u64.to_le_bytes());
        store
            .stage_checkpoint(
                &drasi_core_types::CheckpointKey::Source(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000009a")
                        .expect("fixture UUID"),
                ),
                1,
                Some(&pg_pos),
            )
            .await
            .unwrap();
        let cp = store
            .read_checkpoint(&drasi_core_types::CheckpointKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000009a")
                    .expect("fixture UUID"),
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cp.sequence, 1);
        assert_eq!(cp.source_position.as_ref(), Some(&pg_pos));

        // MSSQL-like: 20 bytes
        let mssql_pos = Bytes::from(vec![0xAA; 20]);
        store
            .stage_checkpoint(
                &drasi_core_types::CheckpointKey::Source(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000032a")
                        .expect("fixture UUID"),
                ),
                2,
                Some(&mssql_pos),
            )
            .await
            .unwrap();
        let cp = store
            .read_checkpoint(&drasi_core_types::CheckpointKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000032a")
                    .expect("fixture UUID"),
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cp.sequence, 2);
        assert_eq!(cp.source_position.as_ref(), Some(&mssql_pos));
        // Previous source's position should still be stored
        let all = store.read_all_checkpoints().await.unwrap();
        assert_eq!(
            all[&drasi_core_types::CheckpointKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000009a")
                    .expect("fixture UUID")
            )]
                .source_position
                .as_ref(),
            Some(&pg_pos)
        );

        // MongoDB-like: 80 bytes
        let mongo_pos = Bytes::from(vec![0xBB; 80]);
        store
            .stage_checkpoint(
                &drasi_core_types::CheckpointKey::Source(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000036e")
                        .expect("fixture UUID"),
                ),
                3,
                Some(&mongo_pos),
            )
            .await
            .unwrap();
        let cp = store
            .read_checkpoint(&drasi_core_types::CheckpointKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000036e")
                    .expect("fixture UUID"),
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cp.sequence, 3);
        assert_eq!(cp.source_position.as_ref(), Some(&mongo_pos));

        // Cosmos DB-like: 120 bytes (resume token)
        let cosmos_pos = Bytes::from(vec![0xCC; 120]);
        store
            .stage_checkpoint(
                &drasi_core_types::CheckpointKey::Source(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000036f")
                        .expect("fixture UUID"),
                ),
                4,
                Some(&cosmos_pos),
            )
            .await
            .unwrap();
        let cp = store
            .read_checkpoint(&drasi_core_types::CheckpointKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000036f")
                    .expect("fixture UUID"),
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cp.sequence, 4);
        assert_eq!(cp.source_position.as_ref(), Some(&cosmos_pos));

        // Volatile source: None position
        store
            .stage_checkpoint(
                &drasi_core_types::CheckpointKey::Source(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000370")
                        .expect("fixture UUID"),
                ),
                5,
                None,
            )
            .await
            .unwrap();
        let cp = store
            .read_checkpoint(&drasi_core_types::CheckpointKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000370")
                    .expect("fixture UUID"),
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cp.sequence, 5);
        assert_eq!(cp.source_position, None);
        // Others still present
        let all = store.read_all_checkpoints().await.unwrap();
        assert_eq!(
            all[&drasi_core_types::CheckpointKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000036f")
                    .expect("fixture UUID")
            )]
                .source_position
                .as_ref(),
            Some(&cosmos_pos)
        );
    }

    /// Test that stage_checkpoint and read_checkpoint are consistent.
    #[tokio::test]
    async fn test_checkpoint_and_sequence_consistency() {
        let store = InMemoryCheckpointStore::new();

        // Write a checkpoint with position
        let pos = Bytes::from_static(b"test-position");
        store
            .stage_checkpoint(
                &drasi_core_types::CheckpointKey::Source(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e3")
                        .expect("fixture UUID"),
                ),
                42,
                Some(&pos),
            )
            .await
            .unwrap();

        let cp = store
            .read_checkpoint(&drasi_core_types::CheckpointKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e3")
                    .expect("fixture UUID"),
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cp.sequence, 42);
        assert_eq!(cp.source_position.as_ref(), Some(&pos));

        // Write checkpoint without position
        store
            .stage_checkpoint(
                &drasi_core_types::CheckpointKey::Source(
                    drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e4")
                        .expect("fixture UUID"),
                ),
                99,
                None,
            )
            .await
            .unwrap();
        let cp = store
            .read_checkpoint(&drasi_core_types::CheckpointKey::Source(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001e4")
                    .expect("fixture UUID"),
            ))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cp.sequence, 99);
        assert_eq!(cp.source_position, None);
    }

    /// Test that resume_from is correctly passed to source on initial subscribe
    /// when no checkpoint exists (should be None).
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_initial_subscribe_no_checkpoint() {
        let (query_manager, source_manager, graph) = create_test_env().await;

        let mut event_rx = graph.subscribe().unwrap();

        let source = CheckpointTestSource::new(
            drasi_core_types::ComponentName::try_new("fresh-source")
                .expect("fixture component name"),
        )
        .unwrap();
        add_source(&source_manager, &graph, source).await.unwrap();
        source_manager
            .start_source_by_name(
                &drasi_core_types::ComponentName::try_new("fresh-source")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("fresh-source").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let config = create_query_config(
            drasi_core_types::ComponentName::try_new("fresh-query")
                .expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("fresh-source")
                .expect("fixture component name")],
        );
        add_query(&query_manager, &graph, config).await.unwrap();
        query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("fresh-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("fresh-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        // Source should have received a subscribe call with resume_from: None
        let source_instance = source_manager
            .get_source_instance_by_name(
                &drasi_core_types::ComponentName::try_new("fresh-source")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        let test_source = source_instance
            .as_any()
            .downcast_ref::<CheckpointTestSource>()
            .unwrap();
        let history = test_source.get_resume_from_history().await;
        assert!(!history.is_empty());
        assert_eq!(
            history[0], None,
            "Initial subscribe should have no resume_from"
        );
    }

    // ========================================================================
    // Fix #4: Dedup end-to-end test
    // ========================================================================

    /// Test that duplicate events (with sequence ≤ last_processed) are skipped on restart.
    /// This validates the dedup logic in the query processor.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_dedup_skips_duplicate_events_after_restart() {
        let (query_manager, source_manager, graph) = create_test_env().await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = CheckpointTestSource::new(
            drasi_core_types::ComponentName::try_new("dedup-source")
                .expect("fixture component name"),
        )
        .unwrap();
        add_source(&source_manager, &graph, source).await.unwrap();
        source_manager
            .start_source_by_name(
                &drasi_core_types::ComponentName::try_new("dedup-source")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("dedup-source").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let config = create_query_config(
            drasi_core_types::ComponentName::try_new("dedup-query")
                .expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("dedup-source")
                .expect("fixture component name")],
        );
        add_query(&query_manager, &graph, config).await.unwrap();
        query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("dedup-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("dedup-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        let source_instance = source_manager
            .get_source_instance_by_name(
                &drasi_core_types::ComponentName::try_new("dedup-source")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        let test_source = source_instance
            .as_any()
            .downcast_ref::<CheckpointTestSource>()
            .unwrap();

        // Inject 3 events — framework will assign sequences 1, 2, 3
        for i in 0..3 {
            let change = drasi_core::models::SourceChange::Insert {
                element: drasi_core::models::Element::Node {
                    metadata: drasi_core::models::ElementMetadata {
                        reference: drasi_core::models::ElementReference::new(
                            "dedup-source",
                            &format!("node{i}"),
                        ),
                        labels: Arc::new([Arc::from("Person")]),
                        effective_from: 1000 + i as u64,
                    },
                    properties: drasi_core::models::ElementPropertyMap::from(
                        vec![(
                            "name".to_string(),
                            drasi_core::evaluation::variable_value::VariableValue::String(format!(
                                "person{i}"
                            )),
                        )]
                        .into_iter()
                        .collect::<std::collections::BTreeMap<_, _>>(),
                    ),
                },
            };
            test_source
                .inject_change_with_position(change, Some(Bytes::from(format!("pos{i}"))))
                .await
                .unwrap();
        }

        // Wait for processing + checkpoint
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        // Stop and restart the query
        query_manager
            .stop_query_by_name(
                &drasi_core_types::ComponentName::try_new("dedup-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("dedup-query").expect("fixture component name"),
            ComponentStatus::Stopped,
            std::time::Duration::from_secs(5),
        )
        .await;

        query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("dedup-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("dedup-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        // Now inject a NEW event (seq 4) — it should be processed
        let new_change = drasi_core::models::SourceChange::Insert {
            element: drasi_core::models::Element::Node {
                metadata: drasi_core::models::ElementMetadata {
                    reference: drasi_core::models::ElementReference::new("dedup-source", "node3"),
                    labels: Arc::new([Arc::from("Person")]),
                    effective_from: 2000,
                },
                properties: drasi_core::models::ElementPropertyMap::from(
                    vec![(
                        "name".to_string(),
                        drasi_core::evaluation::variable_value::VariableValue::String(
                            "new-person".to_string(),
                        ),
                    )]
                    .into_iter()
                    .collect::<std::collections::BTreeMap<_, _>>(),
                ),
            },
        };
        test_source
            .inject_change_with_position(new_change, Some(Bytes::from("pos3")))
            .await
            .unwrap();

        // Wait for processing
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        // Verify the checkpoint advanced to sequence 4 (the new event was processed)
        let query_instance = query_manager
            .get_query_instance_by_name(
                &drasi_core_types::ComponentName::try_new("dedup-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        let drasi_query = crate::test_helpers::checkpoints::query(&query_instance);
        let result_index = drasi_query.get_checkpoint_store().await.unwrap();
        let all_checkpoints = result_index.read_all_checkpoints().await.unwrap();
        let max_seq = all_checkpoints
            .values()
            .map(|cp| cp.sequence)
            .max()
            .unwrap_or(0);
        assert_eq!(
            max_seq, 4,
            "After restart + new event, checkpoint should be at sequence 4"
        );
    }

    // ========================================================================
    // Fix #5: Size validation boundary test
    // ========================================================================

    /// Test the 64KB size limit on source_position.
    /// Positions at or above MAX_SOURCE_POSITION_BYTES (65536) should be stripped.
    #[tokio::test]
    async fn test_source_position_size_validation() {
        let source = CheckpointTestSource::from_id(crate::config::ComponentId::generate()).unwrap();
        let (update_tx, _update_rx) = tokio::sync::mpsc::channel(16);
        source
            .bind_runtime_context(crate::context::SourceRuntimeContext {
                instance_id: "test".to_string(),
                source_id: drasi_core_types::ComponentId::try_new(
                    "00000000-0000-0000-0000-000000000202",
                )
                .expect("fixture UUID"),
                update_tx: update_tx.into(),
                state_store: None,
                identity_provider: None,
                wal_provider: None,
                resource_observer: None,
                log_binding: None,
            })
            .await;
        source.start().await.unwrap();

        let settings = crate::config::SourceSubscriptionSettings {
            source_id: drasi_core_types::ComponentId::try_new(
                "00000000-0000-0000-0000-000000000202",
            )
            .expect("fixture UUID"),
            enable_bootstrap: false,
            query_id: drasi_core_types::ComponentId::try_new(
                "00000000-0000-0000-0000-00000000002b",
            )
            .expect("fixture UUID"),
            nodes: std::collections::HashSet::new(),
            relations: std::collections::HashSet::new(),
            resume_from: None,
            resume_sequence: None,
            request_position_handle: false,
        };
        let sub = source.subscribe(settings).await.unwrap();
        let mut receiver = sub.receiver;

        // Test: position at exactly 65,535 bytes (just under limit) should be preserved
        let pos_under_limit = Bytes::from(vec![0xAA; 65_535]);
        let change = drasi_core::models::SourceChange::Insert {
            element: drasi_core::models::Element::Node {
                metadata: drasi_core::models::ElementMetadata {
                    reference: drasi_core::models::ElementReference::new("src", "n1"),
                    labels: Arc::new([Arc::from("Item")]),
                    effective_from: 1000,
                },
                properties: drasi_core::models::ElementPropertyMap::new(),
            },
        };
        source
            .inject_change_with_position(change, Some(pos_under_limit.clone()))
            .await
            .unwrap();

        let event = receiver.recv().await.unwrap();
        assert_eq!(
            event.source_position,
            Some(pos_under_limit),
            "Position at 65,535 bytes should be preserved"
        );

        // Test: position at exactly 65,536 bytes (at limit, still accepted - limit is >) should be preserved
        let pos_at_limit = Bytes::from(vec![0xBB; 65_536]);
        let change2 = drasi_core::models::SourceChange::Insert {
            element: drasi_core::models::Element::Node {
                metadata: drasi_core::models::ElementMetadata {
                    reference: drasi_core::models::ElementReference::new("src", "n2"),
                    labels: Arc::new([Arc::from("Item")]),
                    effective_from: 1001,
                },
                properties: drasi_core::models::ElementPropertyMap::new(),
            },
        };
        source
            .inject_change_with_position(change2, Some(pos_at_limit.clone()))
            .await
            .unwrap();

        let event2 = receiver.recv().await.unwrap();
        assert_eq!(
            event2.source_position,
            Some(pos_at_limit),
            "Position at exactly 65,536 bytes should be preserved (limit is >)"
        );

        // Test: position at 65,537 bytes (over limit) should be stripped
        let pos_over_limit = Bytes::from(vec![0xCC; 65_537]);
        let change3 = drasi_core::models::SourceChange::Insert {
            element: drasi_core::models::Element::Node {
                metadata: drasi_core::models::ElementMetadata {
                    reference: drasi_core::models::ElementReference::new("src", "n3"),
                    labels: Arc::new([Arc::from("Item")]),
                    effective_from: 1002,
                },
                properties: drasi_core::models::ElementPropertyMap::new(),
            },
        };
        source
            .inject_change_with_position(change3, Some(pos_over_limit))
            .await
            .unwrap();

        let event3 = receiver.recv().await.unwrap();
        // Position is no longer stripped at dispatch time. The size limit
        // is enforced at checkpoint staging, where an oversized position is
        // skipped (preserving the last good checkpoint position) instead of
        // erased. The event itself carries the full position.
        assert_eq!(
            event3.source_position.as_ref().map(|p| p.len()),
            Some(65_537),
            "Oversized position should flow through dispatch (limit enforced at checkpoint)"
        );

        // Verify sequences are still monotonic
        assert_eq!(event3.sequence, 3);
    }

    // ========================================================================
    // Fix #6: Multi-source checkpoint isolation test
    // ========================================================================

    /// Test that two sources feeding one query maintain isolated per-source checkpoints.
    /// On restart, each source should receive its own position via resume_from.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_multi_source_checkpoint_isolation() {
        let (query_manager, source_manager, graph) = create_test_env().await;
        let mut event_rx = graph.subscribe().unwrap();

        // Create two sources
        let source_a = CheckpointTestSource::new(
            drasi_core_types::ComponentName::try_new("src-alpha").expect("fixture component name"),
        )
        .unwrap();
        let source_b = CheckpointTestSource::new(
            drasi_core_types::ComponentName::try_new("src-beta").expect("fixture component name"),
        )
        .unwrap();
        let source_a_id = add_source(&source_manager, &graph, source_a).await.unwrap();
        let source_b_id = add_source(&source_manager, &graph, source_b).await.unwrap();
        source_manager
            .start_source_by_name(
                &drasi_core_types::ComponentName::try_new("src-alpha")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("src-alpha").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;
        source_manager
            .start_source_by_name(
                &drasi_core_types::ComponentName::try_new("src-beta")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("src-beta").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        // Create one query subscribed to both sources
        let config = create_query_config(
            drasi_core_types::ComponentName::try_new("multi-query")
                .expect("fixture component name"),
            vec![
                drasi_core_types::ComponentName::try_new("src-alpha")
                    .expect("fixture component name"),
                drasi_core_types::ComponentName::try_new("src-beta")
                    .expect("fixture component name"),
            ],
        );
        add_query(&query_manager, &graph, config).await.unwrap();
        query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("multi-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("multi-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        // Inject events from source A with position "alpha-pos-final"
        let src_a = source_manager
            .get_source_instance_by_name(
                &drasi_core_types::ComponentName::try_new("src-alpha")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        let test_src_a = src_a
            .as_any()
            .downcast_ref::<CheckpointTestSource>()
            .unwrap();

        let change_a = drasi_core::models::SourceChange::Insert {
            element: drasi_core::models::Element::Node {
                metadata: drasi_core::models::ElementMetadata {
                    reference: drasi_core::models::ElementReference::new("src-alpha", "a1"),
                    labels: Arc::new([Arc::from("Person")]),
                    effective_from: 1000,
                },
                properties: drasi_core::models::ElementPropertyMap::from(
                    vec![(
                        "name".to_string(),
                        drasi_core::evaluation::variable_value::VariableValue::String(
                            "AlphaUser".to_string(),
                        ),
                    )]
                    .into_iter()
                    .collect::<std::collections::BTreeMap<_, _>>(),
                ),
            },
        };
        test_src_a
            .inject_change_with_position(change_a, Some(Bytes::from("alpha-pos-final")))
            .await
            .unwrap();

        // Inject events from source B with position "beta-pos-final"
        let src_b = source_manager
            .get_source_instance_by_name(
                &drasi_core_types::ComponentName::try_new("src-beta")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        let test_src_b = src_b
            .as_any()
            .downcast_ref::<CheckpointTestSource>()
            .unwrap();

        let change_b = drasi_core::models::SourceChange::Insert {
            element: drasi_core::models::Element::Node {
                metadata: drasi_core::models::ElementMetadata {
                    reference: drasi_core::models::ElementReference::new("src-beta", "b1"),
                    labels: Arc::new([Arc::from("Person")]),
                    effective_from: 2000,
                },
                properties: drasi_core::models::ElementPropertyMap::from(
                    vec![(
                        "name".to_string(),
                        drasi_core::evaluation::variable_value::VariableValue::String(
                            "BetaUser".to_string(),
                        ),
                    )]
                    .into_iter()
                    .collect::<std::collections::BTreeMap<_, _>>(),
                ),
            },
        };
        test_src_b
            .inject_change_with_position(change_b, Some(Bytes::from("beta-pos-final")))
            .await
            .unwrap();

        // Wait for processing
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        // Stop and restart the query
        query_manager
            .stop_query_by_name(
                &drasi_core_types::ComponentName::try_new("multi-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("multi-query").expect("fixture component name"),
            ComponentStatus::Stopped,
            std::time::Duration::from_secs(5),
        )
        .await;

        query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("multi-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("multi-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        // Verify each source received its own resume_from position
        // With in-memory backends, checkpoint recovery is NOT propagated to
        // subscription settings (element index is volatile, needs re-bootstrap).
        let history_a = test_src_a.get_resume_from_history().await;
        let history_b = test_src_b.get_resume_from_history().await;

        assert!(
            history_a.len() >= 2,
            "Source A should have at least 2 subscribes, got {}",
            history_a.len()
        );
        assert!(
            history_b.len() >= 2,
            "Source B should have at least 2 subscribes, got {}",
            history_b.len()
        );

        // First subscribe: no checkpoint
        assert_eq!(history_a[0], None);
        assert_eq!(history_b[0], None);

        // Second subscribe: no resume_from (in-memory backend)
        assert_eq!(
            history_a[1], None,
            "Source A should not have resume_from (in-memory backend)"
        );
        assert_eq!(
            history_b[1], None,
            "Source B should not have resume_from (in-memory backend)"
        );

        // But checkpoint isolation should still be verified at the store level
        let query_instance = query_manager
            .get_query_instance_by_name(
                &drasi_core_types::ComponentName::try_new("multi-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        let cp_store = crate::test_helpers::checkpoints::query(&query_instance)
            .get_checkpoint_store()
            .await;
        if let Some(store) = cp_store {
            let checkpoints = store.read_all_checkpoints().await.unwrap();
            // Each source should have its own checkpoint
            assert!(
                checkpoints.contains_key(&drasi_core_types::CheckpointKey::Source(source_a_id)),
                "Source A should have a checkpoint"
            );
            assert!(
                checkpoints.contains_key(&drasi_core_types::CheckpointKey::Source(source_b_id)),
                "Source B should have a checkpoint"
            );
        }
    }

    // ========================================================================
    // Fix #7: Position handle update verification test
    // ========================================================================

    /// Test that the position handle (AtomicU64) is updated with the correct
    /// sequence number after successful checkpoint persistence.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_position_handle_updated_after_checkpoint() {
        let (query_manager, source_manager, graph) = create_test_env().await;
        let mut event_rx = graph.subscribe().unwrap();

        // Create source with position handle enabled
        let source = CheckpointTestSource::new(
            drasi_core_types::ComponentName::try_new("handle-source")
                .expect("fixture component name"),
        )
        .unwrap()
        .with_position_handle();
        add_source(&source_manager, &graph, source).await.unwrap();
        source_manager
            .start_source_by_name(
                &drasi_core_types::ComponentName::try_new("handle-source")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("handle-source").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let config = create_query_config(
            drasi_core_types::ComponentName::try_new("handle-query")
                .expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("handle-source")
                .expect("fixture component name")],
        );
        add_query(&query_manager, &graph, config).await.unwrap();
        query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("handle-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("handle-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        let source_instance = source_manager
            .get_source_instance_by_name(
                &drasi_core_types::ComponentName::try_new("handle-source")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        let test_source = source_instance
            .as_any()
            .downcast_ref::<CheckpointTestSource>()
            .unwrap();

        // Position handle should start at 0 (no events processed yet)
        assert_eq!(
            test_source.get_position_handle_value(),
            0,
            "Position handle should be 0 before any events"
        );

        // Inject an event
        let change = drasi_core::models::SourceChange::Insert {
            element: drasi_core::models::Element::Node {
                metadata: drasi_core::models::ElementMetadata {
                    reference: drasi_core::models::ElementReference::new("handle-source", "h1"),
                    labels: Arc::new([Arc::from("Person")]),
                    effective_from: 1000,
                },
                properties: drasi_core::models::ElementPropertyMap::from(
                    vec![(
                        "name".to_string(),
                        drasi_core::evaluation::variable_value::VariableValue::String(
                            "HandleTest".to_string(),
                        ),
                    )]
                    .into_iter()
                    .collect::<std::collections::BTreeMap<_, _>>(),
                ),
            },
        };
        test_source
            .inject_change_with_position(change, Some(Bytes::from("handle-pos")))
            .await
            .unwrap();

        // Wait for processing + checkpoint
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        // Position handle should now be updated to the sequence of the processed event
        let handle_val = test_source.get_position_handle_value();
        assert_eq!(
            handle_val, 1,
            "Position handle should be 1 after first event processed"
        );

        // Inject a second event
        let change2 = drasi_core::models::SourceChange::Insert {
            element: drasi_core::models::Element::Node {
                metadata: drasi_core::models::ElementMetadata {
                    reference: drasi_core::models::ElementReference::new("handle-source", "h2"),
                    labels: Arc::new([Arc::from("Person")]),
                    effective_from: 2000,
                },
                properties: drasi_core::models::ElementPropertyMap::from(
                    vec![(
                        "name".to_string(),
                        drasi_core::evaluation::variable_value::VariableValue::String(
                            "HandleTest2".to_string(),
                        ),
                    )]
                    .into_iter()
                    .collect::<std::collections::BTreeMap<_, _>>(),
                ),
            },
        };
        test_source
            .inject_change_with_position(change2, Some(Bytes::from("handle-pos-2")))
            .await
            .unwrap();

        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        let handle_val2 = test_source.get_position_handle_value();
        assert_eq!(
            handle_val2, 2,
            "Position handle should be 2 after second event processed"
        );
    }

    // ========================================================================
    // Current query configuration and recovery tests
    // ========================================================================

    /// Retained in-process state for fault injection, not a disk-durability fixture.
    struct RetainedIndexes {
        set: IndexSet,
        checkpoint: Arc<dyn CheckpointStore>,
        outbox: Arc<InMemoryOutboxWriter>,
        live: Arc<InMemoryLiveResultsWriter>,
    }

    impl RetainedIndexes {
        fn new(checkpoint: Arc<dyn CheckpointStore>) -> Self {
            let element = Arc::new(InMemoryElementIndex::new());
            Self {
                set: IndexSet {
                    element_index: element.clone(),
                    archive_index: element,
                    result_index: Arc::new(InMemoryResultIndex::new()),
                    future_queue: Arc::new(InMemoryFutureQueue::new()),
                    session_control: Arc::new(NoOpSessionControl),
                },
                checkpoint,
                outbox: Arc::new(InMemoryOutboxWriter::new()),
                live: Arc::new(InMemoryLiveResultsWriter::new()),
            }
        }

        fn create(&self) -> CreatedIndexes {
            CreatedIndexes {
                set: IndexSet {
                    element_index: self.set.element_index.clone(),
                    archive_index: self.set.archive_index.clone(),
                    result_index: self.set.result_index.clone(),
                    future_queue: self.set.future_queue.clone(),
                    session_control: self.set.session_control.clone(),
                },
                checkpoint_store: Some(self.checkpoint.clone()),
                live_results_writer: Some(self.live.clone()),
                outbox_writer: Some(self.outbox.clone()),
            }
        }
    }

    /// Exposes the persistent-query protocol for same-process recovery tests.
    struct PersistentInMemoryCheckpointStore {
        inner: drasi_core::in_memory_index::in_memory_checkpoint_store::InMemoryCheckpointStore,
    }

    impl PersistentInMemoryCheckpointStore {
        fn new() -> Self {
            Self {
                inner: drasi_core::in_memory_index::in_memory_checkpoint_store::InMemoryCheckpointStore::new(),
            }
        }
    }

    #[async_trait::async_trait]
    impl CheckpointStore for PersistentInMemoryCheckpointStore {
        fn is_persistent(&self) -> bool {
            true
        }

        async fn stage_checkpoint(
            &self,
            source_id: &drasi_core_types::CheckpointKey,
            sequence: u64,
            source_position: Option<&Bytes>,
        ) -> Result<(), drasi_core::interface::IndexError> {
            self.inner
                .stage_checkpoint(source_id, sequence, source_position)
                .await
        }

        async fn read_checkpoint(
            &self,
            source_id: &drasi_core_types::CheckpointKey,
        ) -> Result<
            Option<drasi_core::interface::SourceCheckpoint>,
            drasi_core::interface::IndexError,
        > {
            self.inner.read_checkpoint(source_id).await
        }

        async fn read_all_checkpoints(
            &self,
        ) -> Result<
            std::collections::HashMap<
                drasi_core_types::CheckpointKey,
                drasi_core::interface::SourceCheckpoint,
            >,
            drasi_core::interface::IndexError,
        > {
            self.inner.read_all_checkpoints().await
        }

        async fn clear_checkpoints(&self) -> Result<(), drasi_core::interface::IndexError> {
            self.inner.clear_checkpoints().await
        }

        async fn write_config_hash(
            &self,
            _hash: u64,
        ) -> Result<(), drasi_core::interface::IndexError> {
            Err(drasi_core::interface::IndexError::NotSupported)
        }

        async fn read_config_hash(&self) -> Result<Option<u64>, drasi_core::interface::IndexError> {
            Err(drasi_core::interface::IndexError::NotSupported)
        }

        async fn stage_result_sequence(
            &self,
            query_id: &drasi_core_types::OutputPartition,
            sequence: u64,
        ) -> Result<(), drasi_core::interface::IndexError> {
            self.inner.stage_result_sequence(query_id, sequence).await
        }

        async fn read_result_sequence(
            &self,
            query_id: &drasi_core_types::OutputPartition,
        ) -> Result<Option<u64>, drasi_core::interface::IndexError> {
            self.inner.read_result_sequence(query_id).await
        }

        async fn write_output_generation(
            &self,
            query_id: &drasi_core_types::OutputPartition,
            generation: u64,
        ) -> Result<(), drasi_core::interface::IndexError> {
            self.inner
                .write_output_generation(query_id, generation)
                .await
        }

        async fn read_output_generation(
            &self,
            query_id: &drasi_core_types::OutputPartition,
        ) -> Result<Option<u64>, drasi_core::interface::IndexError> {
            self.inner.read_output_generation(query_id).await
        }
    }

    pub(super) struct MockPersistentPlugin {
        indexes: RwLock<
            std::collections::HashMap<
                (crate::StorageScope, crate::ComponentId),
                Arc<RetainedIndexes>,
            >,
        >,
    }

    impl MockPersistentPlugin {
        pub(super) fn new() -> Self {
            Self {
                indexes: RwLock::new(std::collections::HashMap::new()),
            }
        }
    }

    #[async_trait::async_trait]
    impl crate::indexes::IndexBackendPlugin for MockPersistentPlugin {
        async fn create_indexes(
            &self,
            query_id: &drasi_core_types::ComponentId,
        ) -> Result<drasi_core::interface::CreatedIndexes, drasi_core::interface::IndexError>
        {
            self.create_scoped_indexes(&crate::StorageScope::default(), query_id)
                .await
        }

        async fn create_scoped_indexes(
            &self,
            scope: &crate::StorageScope,
            query_id: &crate::ComponentId,
        ) -> Result<drasi_core::interface::CreatedIndexes, drasi_core::interface::IndexError>
        {
            let mut indexes = self.indexes.write().await;
            Ok(indexes
                .entry((scope.clone(), query_id.clone()))
                .or_insert_with(|| {
                    Arc::new(RetainedIndexes::new(Arc::new(
                        PersistentInMemoryCheckpointStore::new(),
                    )))
                })
                .create())
        }

        fn is_volatile(&self) -> bool {
            false
        }
    }

    /// Create test env with a persistent mock backend.
    async fn create_test_env_with_persistent_backend() -> (
        Arc<crate::test_helpers::managers::QueryManager>,
        Arc<crate::test_helpers::managers::SourceManager>,
        crate::component_graph::ComponentGraphView,
    ) {
        let index_factory = Arc::new(crate::indexes::IndexFactory::new(
            vec![],
            std::collections::HashMap::from([(
                "persistent".to_string(),
                Arc::new(MockPersistentPlugin::new())
                    as Arc<dyn crate::indexes::IndexBackendPlugin>,
            )]),
        ));
        let middleware_registry = Arc::new(MiddlewareTypeRegistry::new());

        let core =
            crate::test_helpers::managers::core(index_factory, middleware_registry, None).await;
        (
            Arc::new(crate::test_helpers::managers::QueryManager(core.clone())),
            Arc::new(crate::test_helpers::managers::SourceManager(core.clone())),
            core.component_graph(),
        )
    }

    /// Create a query config that uses a persistent storage backend.
    fn create_persistent_query_config(
        id: drasi_core_types::ComponentName,
        sources: Vec<crate::ComponentName>,
    ) -> QueryConfig {
        use crate::indexes::config::StorageBackendRef;
        QueryConfig {
            id: None,
            name: id,
            query: "MATCH (n:Person) RETURN n.name".to_string(),
            query_language: QueryLanguage::Cypher,
            middleware: vec![],
            inputs: sources
                .into_iter()
                .map(|source_id| QueryInputConfig {
                    enable_bootstrap: None,
                    nodes: vec![],
                    relations: vec![],
                    component: crate::config::ComponentReference::by_name(source_id),
                    pipeline: vec![],
                    port: None,
                })
                .collect(),
            auto_start: true,
            joins: None,
            enable_bootstrap: false,
            priority_queue_capacity: None,
            dispatch_buffer_capacity: None,
            dispatch_mode: None,
            storage_backend: Some(StorageBackendRef::Named("persistent".to_string())),
            recovery_policy: None,
            outbox_capacity: 1000,
            bootstrap_timeout_secs: 300,
            result: Default::default(),
            bootstrap_provider: None,
        }
    }

    async fn change_stored_configuration(
        store: &dyn CheckpointStore,
        query_id: drasi_core_types::ComponentId,
        query: drasi_core_types::ComponentName,
        source: drasi_core_types::ComponentId,
    ) {
        let mut config = create_persistent_query_config(query.clone(), vec![]);
        config.inputs.push(QueryInputConfig {
            enable_bootstrap: None,
            nodes: vec![],
            relations: vec![],
            component: crate::config::ComponentReference::by_id(source),
            pipeline: vec![],
            port: None,
        });
        config.query = "MATCH (n:Person) RETURN n.age".into();
        let definition = ContinuousQueryDefinition {
            graph_id: ComponentBatch::GRAPH_ID.into(),
            id: query_id,
            query: config.query.clone(),
            language: ComputationQueryLanguage::Cypher,
            output_stream: StreamId::try_new(format!("{query}/out")).unwrap(),
            outbox_capacity: std::num::NonZeroUsize::new(config.outbox_capacity).unwrap(),
        };
        let config = config.with_assigned_id(definition.id.clone());
        let bytes = definition
            .configuration_bytes(
                &QueryExecutionSettings::from_configuration(&config)
                    .expect("fixture execution settings"),
            )
            .unwrap();
        let configuration_key =
            drasi_core_types::CheckpointKey::Metadata(QUERY_CONFIGURATION.into());
        store
            .stage_checkpoint(&configuration_key, 1, Some(&bytes))
            .await
            .unwrap();
    }

    /// Test that when the query config hasn't changed, checkpoints are preserved
    /// across stop/start and resume_from is populated on restart.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_configuration_match_preserves_checkpoints() {
        let (query_manager, source_manager, graph) =
            create_test_env_with_persistent_backend().await;
        let mut event_rx = graph.subscribe().unwrap();

        // Add and start source
        let source = CheckpointTestSource::new(
            drasi_core_types::ComponentName::try_new("hash-src").expect("fixture component name"),
        )
        .unwrap();
        let source_id = add_source(&source_manager, &graph, source).await.unwrap();
        source_manager
            .start_source_by_name(
                &drasi_core_types::ComponentName::try_new("hash-src")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("hash-src").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        // Create + start query with persistent backend
        let config = create_persistent_query_config(
            drasi_core_types::ComponentName::try_new("hash-query").expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("hash-src")
                .expect("fixture component name")],
        );
        add_query(&query_manager, &graph, config).await.unwrap();
        query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("hash-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("hash-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        // Inject an event
        let source_instance = source_manager
            .get_source_instance_by_name(
                &drasi_core_types::ComponentName::try_new("hash-src")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        let test_source = source_instance
            .as_any()
            .downcast_ref::<CheckpointTestSource>()
            .unwrap();

        let change = drasi_core::models::SourceChange::Insert {
            element: drasi_core::models::Element::Node {
                metadata: drasi_core::models::ElementMetadata {
                    reference: drasi_core::models::ElementReference::new("hash-src", "p1"),
                    labels: Arc::new([Arc::from("Person")]),
                    effective_from: 1000,
                },
                properties: drasi_core::models::ElementPropertyMap::from(
                    vec![(
                        "name".to_string(),
                        drasi_core::evaluation::variable_value::VariableValue::String(
                            "Alice".to_string(),
                        ),
                    )]
                    .into_iter()
                    .collect::<std::collections::BTreeMap<_, _>>(),
                ),
            },
        };
        test_source
            .inject_change_with_position(change, Some(Bytes::from("pos-1")))
            .await
            .unwrap();

        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        // Verify checkpoint was written
        let query_instance = query_manager
            .get_query_instance_by_name(
                &drasi_core_types::ComponentName::try_new("hash-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        let cp_store = crate::test_helpers::checkpoints::query(&query_instance)
            .get_checkpoint_store()
            .await
            .expect("Should have checkpoint store");
        let cp = cp_store
            .read_checkpoint(&drasi_core_types::CheckpointKey::Source(source_id.clone()))
            .await
            .unwrap();
        assert!(
            cp.is_some(),
            "Checkpoint should exist after processing event"
        );
        let cp_seq_before = cp.unwrap().sequence;

        // Stop query
        query_manager
            .stop_query_by_name(
                &drasi_core_types::ComponentName::try_new("hash-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("hash-query").expect("fixture component name"),
            ComponentStatus::Stopped,
            std::time::Duration::from_secs(5),
        )
        .await;

        // Restart with same config — checkpoints should be preserved
        query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("hash-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("hash-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        // With persistent backend, source should receive resume_from on restart
        let resume_history = test_source.get_resume_from_history().await;
        assert!(
            resume_history.len() >= 2,
            "Expected at least 2 subscribe calls"
        );
        assert_eq!(
            resume_history[1],
            Some(Bytes::from("pos-1")),
            "Second subscribe should have resume_from from checkpoint"
        );

        // Verify checkpoint persisted across restart
        let query_instance = query_manager
            .get_query_instance_by_name(
                &drasi_core_types::ComponentName::try_new("hash-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        let cp_store = crate::test_helpers::checkpoints::query(&query_instance)
            .get_checkpoint_store()
            .await
            .expect("Should have checkpoint store");
        let cp = cp_store
            .read_checkpoint(&drasi_core_types::CheckpointKey::Source(source_id.clone()))
            .await
            .unwrap()
            .expect("Checkpoint should still exist");
        assert_eq!(
            cp.sequence, cp_seq_before,
            "Checkpoint sequence should be preserved"
        );
    }

    /// Test that when the query config changes (different query text), checkpoints
    /// are cleared and a full bootstrap is triggered.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_configuration_change_clears_checkpoints() {
        let (query_manager, source_manager, graph) =
            create_test_env_with_persistent_backend().await;
        let mut event_rx = graph.subscribe().unwrap();

        // Add and start source
        let source = CheckpointTestSource::new(
            drasi_core_types::ComponentName::try_new("mismatch-src")
                .expect("fixture component name"),
        )
        .unwrap();
        let source_id = add_source(&source_manager, &graph, source).await.unwrap();
        source_manager
            .start_source_by_name(
                &drasi_core_types::ComponentName::try_new("mismatch-src")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("mismatch-src").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        // Create + start query with persistent backend
        let mut config = create_persistent_query_config(
            drasi_core_types::ComponentName::try_new("mismatch-query")
                .expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("mismatch-src")
                .expect("fixture component name")],
        );
        config.recovery_policy = Some(crate::RecoveryPolicy::AutoReset);
        let query_id = add_query(&query_manager, &graph, config).await.unwrap();
        query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("mismatch-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("mismatch-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        // Inject an event so a checkpoint is written
        let source_instance = source_manager
            .get_source_instance_by_name(
                &drasi_core_types::ComponentName::try_new("mismatch-src")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        let test_source = source_instance
            .as_any()
            .downcast_ref::<CheckpointTestSource>()
            .unwrap();

        let change = drasi_core::models::SourceChange::Insert {
            element: drasi_core::models::Element::Node {
                metadata: drasi_core::models::ElementMetadata {
                    reference: drasi_core::models::ElementReference::new("mismatch-src", "p1"),
                    labels: Arc::new([Arc::from("Person")]),
                    effective_from: 1000,
                },
                properties: drasi_core::models::ElementPropertyMap::from(
                    vec![(
                        "name".to_string(),
                        drasi_core::evaluation::variable_value::VariableValue::String(
                            "Bob".to_string(),
                        ),
                    )]
                    .into_iter()
                    .collect::<std::collections::BTreeMap<_, _>>(),
                ),
            },
        };
        test_source
            .inject_change_with_position(change, Some(Bytes::from("mismatch-pos")))
            .await
            .unwrap();

        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        // Verify checkpoint was written
        let query_instance = query_manager
            .get_query_instance_by_name(
                &drasi_core_types::ComponentName::try_new("mismatch-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        let cp_store = crate::test_helpers::checkpoints::query(&query_instance)
            .get_checkpoint_store()
            .await
            .expect("Should have checkpoint store");
        let cp = cp_store
            .read_checkpoint(&drasi_core_types::CheckpointKey::Source(source_id.clone()))
            .await
            .unwrap();
        assert!(cp.is_some(), "Checkpoint should exist before config change");

        let configuration_key =
            drasi_core_types::CheckpointKey::Metadata(QUERY_CONFIGURATION.into());
        let configuration_before = crate::test_helpers::checkpoints::raw_store(&query_instance)
            .await
            .unwrap()
            .read_checkpoint(&configuration_key)
            .await
            .unwrap()
            .and_then(|record| record.source_position);
        assert!(
            configuration_before.is_some(),
            "Current configuration must be written on first start"
        );

        // Stop query
        query_manager
            .stop_query_by_name(
                &drasi_core_types::ComponentName::try_new("mismatch-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("mismatch-query").expect("fixture component name"),
            ComponentStatus::Stopped,
            std::time::Duration::from_secs(5),
        )
        .await;

        // Simulate a retained configuration from a different deployment.
        change_stored_configuration(
            &*cp_store,
            query_id,
            drasi_core_types::ComponentName::try_new("mismatch-query")
                .expect("fixture component name"),
            source_id.clone(),
        )
        .await;

        // Restart with changed config — checkpoints should be cleared
        query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("mismatch-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("mismatch-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        // With a config change, source should NOT receive resume_from
        let resume_history = test_source.get_resume_from_history().await;
        assert!(
            resume_history.len() >= 2,
            "Expected at least 2 subscribe calls"
        );
        assert_eq!(
            resume_history[1], None,
            "After config change, subscribe should have no resume_from (checkpoints cleared)"
        );

        // Verify checkpoints were cleared
        let query_instance = query_manager
            .get_query_instance_by_name(
                &drasi_core_types::ComponentName::try_new("mismatch-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        let cp_store = crate::test_helpers::checkpoints::query(&query_instance)
            .get_checkpoint_store()
            .await
            .expect("Should have checkpoint store");
        // The rebuilt query's bootstrap may record a fresh sequence-zero
        // boundary for a source that contributed no snapshot; nothing from the
        // previous configuration's progress survives.
        let all_cp = cp_store.read_all_checkpoints().await.unwrap();
        assert!(
            all_cp
                .values()
                .all(|checkpoint| checkpoint.sequence == 0 && checkpoint.source_position.is_none()),
            "Checkpoints should be cleared after config change: {all_cp:?}"
        );

        let configuration_after = crate::test_helpers::checkpoints::raw_store(&query_instance)
            .await
            .unwrap()
            .read_checkpoint(&configuration_key)
            .await
            .unwrap()
            .and_then(|record| record.source_position);
        assert!(
            configuration_after.is_some(),
            "New configuration must be written"
        );
        assert_eq!(
            configuration_before, configuration_after,
            "AutoReset must replace the stale retained configuration with the current definition"
        );
    }

    // ========================================================================
    // Fix #8: Sequence recovery post-restart test
    // ========================================================================

    /// Test that after restart, the sequence counter continues from where it left off.
    /// If 3 events were processed before restart (seq 1,2,3), the next event after
    /// restart should get seq 4, not seq 1.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_sequence_recovery_continues_after_restart() {
        let (query_manager, source_manager, graph) = create_test_env().await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = CheckpointTestSource::new(
            drasi_core_types::ComponentName::try_new("recov-source")
                .expect("fixture component name"),
        )
        .unwrap();
        let source_id = add_source(&source_manager, &graph, source).await.unwrap();
        source_manager
            .start_source_by_name(
                &drasi_core_types::ComponentName::try_new("recov-source")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("recov-source").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let config = create_query_config(
            drasi_core_types::ComponentName::try_new("recov-query")
                .expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("recov-source")
                .expect("fixture component name")],
        );
        add_query(&query_manager, &graph, config).await.unwrap();
        query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("recov-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("recov-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        let source_instance = source_manager
            .get_source_instance_by_name(
                &drasi_core_types::ComponentName::try_new("recov-source")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        let test_source = source_instance
            .as_any()
            .downcast_ref::<CheckpointTestSource>()
            .unwrap();

        // Inject 3 events (will get sequences 1, 2, 3)
        for i in 0..3 {
            let change = drasi_core::models::SourceChange::Insert {
                element: drasi_core::models::Element::Node {
                    metadata: drasi_core::models::ElementMetadata {
                        reference: drasi_core::models::ElementReference::new(
                            "recov-source",
                            &format!("r{i}"),
                        ),
                        labels: Arc::new([Arc::from("Person")]),
                        effective_from: 1000 + i as u64,
                    },
                    properties: drasi_core::models::ElementPropertyMap::from(
                        vec![(
                            "name".to_string(),
                            drasi_core::evaluation::variable_value::VariableValue::String(format!(
                                "recov{i}"
                            )),
                        )]
                        .into_iter()
                        .collect::<std::collections::BTreeMap<_, _>>(),
                    ),
                },
            };
            test_source
                .inject_change_with_position(change, Some(Bytes::from(format!("rpos{i}"))))
                .await
                .unwrap();
        }

        // Wait for processing + checkpoint
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        // Verify checkpoint is at seq 3
        let query_instance = query_manager
            .get_query_instance_by_name(
                &drasi_core_types::ComponentName::try_new("recov-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        let drasi_query = crate::test_helpers::checkpoints::query(&query_instance);
        let checkpoint_store = drasi_query.get_checkpoint_store().await.unwrap();
        let cp_before = checkpoint_store
            .read_checkpoint(&drasi_core_types::CheckpointKey::Source(source_id.clone()))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cp_before.sequence, 3);

        // Stop and restart
        query_manager
            .stop_query_by_name(
                &drasi_core_types::ComponentName::try_new("recov-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("recov-query").expect("fixture component name"),
            ComponentStatus::Stopped,
            std::time::Duration::from_secs(5),
        )
        .await;

        query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("recov-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("recov-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        // Verify the source was re-subscribed on restart. With an in-memory
        // backend, checkpoint recovery is not propagated, so resume_from stays
        // None on both subscribe calls.
        let resume_history = test_source.get_resume_from_history().await;
        assert!(
            resume_history.len() >= 2,
            "Expected at least 2 subscribe calls"
        );
        assert_eq!(
            resume_history[0], None,
            "First subscribe should have no resume_from"
        );
        assert_eq!(
            resume_history[1], None,
            "Second subscribe should have no resume_from (in-memory backend)"
        );

        // Inject a new event after restart — with in-memory, sequence starts fresh from 0
        let new_change = drasi_core::models::SourceChange::Insert {
            element: drasi_core::models::Element::Node {
                metadata: drasi_core::models::ElementMetadata {
                    reference: drasi_core::models::ElementReference::new("recov-source", "r-new"),
                    labels: Arc::new([Arc::from("Person")]),
                    effective_from: 3000,
                },
                properties: drasi_core::models::ElementPropertyMap::from(
                    vec![(
                        "name".to_string(),
                        drasi_core::evaluation::variable_value::VariableValue::String(
                            "new-after-restart".to_string(),
                        ),
                    )]
                    .into_iter()
                    .collect::<std::collections::BTreeMap<_, _>>(),
                ),
            },
        };
        test_source
            .inject_change_with_position(new_change, Some(Bytes::from("rpos-new")))
            .await
            .unwrap();

        // Wait for processing
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        // Verify checkpoint was written for the new event.
        let cp_after = checkpoint_store
            .read_checkpoint(&drasi_core_types::CheckpointKey::Source(source_id))
            .await
            .unwrap();
        assert!(
            cp_after.is_some(),
            "Checkpoint should be updated for the new event"
        );
    }
    // ========================================================================
    // Error-path tests — failable checkpoint store
    // ========================================================================

    /// A checkpoint store wrapper that allows injecting failures on specific
    /// operations, for testing configuration and reset failure handling.
    struct FailableCheckpointStore {
        inner: PersistentInMemoryCheckpointStore,
        fail_read_configuration: std::sync::atomic::AtomicBool,
        fail_clear_checkpoints: std::sync::atomic::AtomicBool,
        fail_write_result_sequence: std::sync::atomic::AtomicBool,
    }

    impl FailableCheckpointStore {
        fn new() -> Self {
            Self {
                inner: PersistentInMemoryCheckpointStore::new(),
                fail_read_configuration: std::sync::atomic::AtomicBool::new(false),
                fail_clear_checkpoints: std::sync::atomic::AtomicBool::new(false),
                fail_write_result_sequence: std::sync::atomic::AtomicBool::new(false),
            }
        }

        fn set_fail_read_configuration(&self, fail: bool) {
            self.fail_read_configuration
                .store(fail, std::sync::atomic::Ordering::Relaxed);
        }

        fn set_fail_clear_checkpoints(&self, fail: bool) {
            self.fail_clear_checkpoints
                .store(fail, std::sync::atomic::Ordering::Relaxed);
        }

        fn set_fail_write_result_sequence(&self, fail: bool) {
            self.fail_write_result_sequence
                .store(fail, std::sync::atomic::Ordering::Relaxed);
        }

        fn check_result_sequence_write(&self) -> Result<(), drasi_core::interface::IndexError> {
            if self
                .fail_write_result_sequence
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                return Err(drasi_core::interface::IndexError::other(
                    std::io::Error::other("injected result sequence write failure"),
                ));
            }
            Ok(())
        }
    }

    #[async_trait::async_trait]
    impl CheckpointStore for FailableCheckpointStore {
        fn is_persistent(&self) -> bool {
            true
        }

        async fn stage_checkpoint(
            &self,
            source_id: &drasi_core_types::CheckpointKey,
            sequence: u64,
            source_position: Option<&Bytes>,
        ) -> Result<(), drasi_core::interface::IndexError> {
            self.inner
                .stage_checkpoint(source_id, sequence, source_position)
                .await
        }

        async fn read_checkpoint(
            &self,
            source_id: &drasi_core_types::CheckpointKey,
        ) -> Result<
            Option<drasi_core::interface::SourceCheckpoint>,
            drasi_core::interface::IndexError,
        > {
            if source_id.metadata_name() == Some(QUERY_CONFIGURATION)
                && self
                    .fail_read_configuration
                    .load(std::sync::atomic::Ordering::Relaxed)
            {
                return Err(drasi_core::interface::IndexError::other(
                    std::io::Error::other("injected configuration read failure"),
                ));
            }
            self.inner.read_checkpoint(source_id).await
        }

        async fn read_all_checkpoints(
            &self,
        ) -> Result<
            std::collections::HashMap<
                drasi_core_types::CheckpointKey,
                drasi_core::interface::SourceCheckpoint,
            >,
            drasi_core::interface::IndexError,
        > {
            self.inner.read_all_checkpoints().await
        }

        async fn clear_checkpoints(&self) -> Result<(), drasi_core::interface::IndexError> {
            if self
                .fail_clear_checkpoints
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                return Err(drasi_core::interface::IndexError::other(
                    std::io::Error::other("injected clear_checkpoints failure"),
                ));
            }
            self.inner.clear_checkpoints().await
        }

        async fn write_config_hash(
            &self,
            hash: u64,
        ) -> Result<(), drasi_core::interface::IndexError> {
            self.inner.write_config_hash(hash).await
        }

        async fn read_config_hash(&self) -> Result<Option<u64>, drasi_core::interface::IndexError> {
            self.inner.read_config_hash().await
        }

        async fn stage_result_sequence(
            &self,
            query_id: &drasi_core_types::OutputPartition,
            sequence: u64,
        ) -> Result<(), drasi_core::interface::IndexError> {
            self.check_result_sequence_write()?;
            self.inner.stage_result_sequence(query_id, sequence).await
        }

        async fn write_result_sequence(
            &self,
            query_id: &drasi_core_types::OutputPartition,
            sequence: u64,
        ) -> Result<(), drasi_core::interface::IndexError> {
            self.check_result_sequence_write()?;
            self.inner.write_result_sequence(query_id, sequence).await
        }

        async fn read_result_sequence(
            &self,
            query_id: &drasi_core_types::OutputPartition,
        ) -> Result<Option<u64>, drasi_core::interface::IndexError> {
            self.inner.read_result_sequence(query_id).await
        }

        async fn write_output_generation(
            &self,
            query_id: &drasi_core_types::OutputPartition,
            generation: u64,
        ) -> Result<(), drasi_core::interface::IndexError> {
            self.inner
                .write_output_generation(query_id, generation)
                .await
        }

        async fn read_output_generation(
            &self,
            query_id: &drasi_core_types::OutputPartition,
        ) -> Result<Option<u64>, drasi_core::interface::IndexError> {
            self.inner.read_output_generation(query_id).await
        }
    }

    /// Element index that can fail `clear()` after durable hash/output writes.
    struct ClearFailingElementIndex {
        inner: Arc<drasi_core::in_memory_index::in_memory_element_index::InMemoryElementIndex>,
        fail_clear: std::sync::atomic::AtomicBool,
        fail_clear_archive: std::sync::atomic::AtomicBool,
    }

    impl ClearFailingElementIndex {
        fn new() -> Self {
            Self {
                inner: Arc::new(
                    drasi_core::in_memory_index::in_memory_element_index::InMemoryElementIndex::new(
                    ),
                ),
                fail_clear: std::sync::atomic::AtomicBool::new(false),
                fail_clear_archive: std::sync::atomic::AtomicBool::new(false),
            }
        }

        fn set_fail_clear(&self, fail: bool) {
            self.fail_clear
                .store(fail, std::sync::atomic::Ordering::Relaxed);
        }

        fn set_fail_clear_archive(&self, fail: bool) {
            self.fail_clear_archive
                .store(fail, std::sync::atomic::Ordering::Relaxed);
        }
    }

    #[async_trait::async_trait]
    impl ElementIndex for ClearFailingElementIndex {
        async fn get_element(
            &self,
            element_ref: &drasi_core::models::ElementReference,
        ) -> Result<Option<Arc<drasi_core::models::Element>>, drasi_core::interface::IndexError>
        {
            self.inner.get_element(element_ref).await
        }

        async fn set_element(
            &self,
            element: &drasi_core::models::Element,
            slot_affinity: &Vec<usize>,
        ) -> Result<(), drasi_core::interface::IndexError> {
            self.inner.set_element(element, slot_affinity).await
        }

        async fn delete_element(
            &self,
            element_ref: &drasi_core::models::ElementReference,
        ) -> Result<(), drasi_core::interface::IndexError> {
            self.inner.delete_element(element_ref).await
        }

        async fn get_slot_element_by_ref(
            &self,
            slot: usize,
            element_ref: &drasi_core::models::ElementReference,
        ) -> Result<Option<Arc<drasi_core::models::Element>>, drasi_core::interface::IndexError>
        {
            self.inner.get_slot_element_by_ref(slot, element_ref).await
        }

        async fn get_slot_elements_by_inbound(
            &self,
            slot: usize,
            inbound_ref: &drasi_core::models::ElementReference,
        ) -> Result<drasi_core::interface::ElementStream, drasi_core::interface::IndexError>
        {
            self.inner
                .get_slot_elements_by_inbound(slot, inbound_ref)
                .await
        }

        async fn get_slot_elements_by_outbound(
            &self,
            slot: usize,
            outbound_ref: &drasi_core::models::ElementReference,
        ) -> Result<drasi_core::interface::ElementStream, drasi_core::interface::IndexError>
        {
            self.inner
                .get_slot_elements_by_outbound(slot, outbound_ref)
                .await
        }

        async fn clear(&self) -> Result<(), drasi_core::interface::IndexError> {
            if self.fail_clear.load(std::sync::atomic::Ordering::Relaxed) {
                return Err(drasi_core::interface::IndexError::other(
                    std::io::Error::other("injected element index clear failure"),
                ));
            }
            ElementIndex::clear(&*self.inner).await
        }

        async fn set_joins(
            &self,
            joins: &[IndexJoin],
        ) -> Result<(), drasi_core::interface::IndexError> {
            self.inner.set_joins(joins).await
        }
    }

    #[async_trait::async_trait]
    impl ElementArchiveIndex for ClearFailingElementIndex {
        async fn get_element_as_at(
            &self,
            element_ref: &drasi_core::models::ElementReference,
            time: ElementTimestamp,
        ) -> Result<Option<Arc<drasi_core::models::Element>>, drasi_core::interface::IndexError>
        {
            self.inner.get_element_as_at(element_ref, time).await
        }

        async fn get_element_versions(
            &self,
            element_ref: &drasi_core::models::ElementReference,
            range: TimestampRange<ElementTimestamp>,
        ) -> Result<drasi_core::interface::ElementStream, drasi_core::interface::IndexError>
        {
            self.inner.get_element_versions(element_ref, range).await
        }

        async fn clear(&self) -> Result<(), drasi_core::interface::IndexError> {
            if self
                .fail_clear_archive
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                return Err(drasi_core::interface::IndexError::other(
                    std::io::Error::other("injected archive index clear failure"),
                ));
            }
            ElementArchiveIndex::clear(&*self.inner).await
        }
    }

    struct FailableIndexes {
        retained: RetainedIndexes,
        checkpoint: Arc<FailableCheckpointStore>,
        element: Arc<ClearFailingElementIndex>,
    }

    struct FailablePlugin {
        indexes: RwLock<
            std::collections::HashMap<
                (crate::StorageScope, crate::ComponentId),
                Arc<FailableIndexes>,
            >,
        >,
    }

    impl FailablePlugin {
        fn new() -> Self {
            Self {
                indexes: RwLock::new(std::collections::HashMap::new()),
            }
        }

        async fn get_indexes(
            &self,
            query_id: &drasi_core_types::ComponentId,
        ) -> Arc<FailableIndexes> {
            self.scoped_indexes(
                &crate::test_helpers::checkpoints::storage_scope(query_id),
                query_id,
            )
            .await
        }

        async fn scoped_indexes(
            &self,
            scope: &crate::StorageScope,
            query_id: &crate::ComponentId,
        ) -> Arc<FailableIndexes> {
            let mut map = self.indexes.write().await;
            map.entry((scope.clone(), query_id.clone()))
                .or_insert_with(|| {
                    let checkpoint = Arc::new(FailableCheckpointStore::new());
                    let element = Arc::new(ClearFailingElementIndex::new());
                    let mut retained = RetainedIndexes::new(checkpoint.clone());
                    retained.set.element_index = element.clone();
                    retained.set.archive_index = element.clone();
                    Arc::new(FailableIndexes {
                        retained,
                        checkpoint,
                        element,
                    })
                })
                .clone()
        }

        async fn get_store(&self, query_id: &crate::ComponentId) -> Arc<FailableCheckpointStore> {
            self.get_indexes(query_id).await.checkpoint.clone()
        }

        async fn get_element_index(
            &self,
            query_id: &crate::ComponentId,
        ) -> Arc<ClearFailingElementIndex> {
            self.get_indexes(query_id).await.element.clone()
        }

        async fn reset_marker(
            &self,
            query_id: &drasi_core_types::ComponentId,
        ) -> serde_json::Value {
            let rows = self
                .get_indexes(query_id)
                .await
                .retained
                .outbox
                .read_from(&query_reset_key(query_id), 0)
                .await
                .unwrap();
            assert_eq!(rows.len(), 1, "one current reset marker must be retained");
            assert_eq!(rows[0].0, 1);
            serde_json::from_slice(&rows[0].1).unwrap()
        }
    }

    #[async_trait::async_trait]
    impl crate::indexes::IndexBackendPlugin for FailablePlugin {
        async fn create_indexes(
            &self,
            query_id: &drasi_core_types::ComponentId,
        ) -> Result<drasi_core::interface::CreatedIndexes, drasi_core::interface::IndexError>
        {
            self.create_scoped_indexes(&crate::StorageScope::default(), query_id)
                .await
        }

        async fn create_scoped_indexes(
            &self,
            scope: &crate::StorageScope,
            query_id: &crate::ComponentId,
        ) -> Result<drasi_core::interface::CreatedIndexes, drasi_core::interface::IndexError>
        {
            Ok(self.scoped_indexes(scope, query_id).await.retained.create())
        }

        fn is_volatile(&self) -> bool {
            false
        }
    }

    /// Create test env with a failable backend plugin.
    async fn create_test_env_with_failable_backend(
        plugin: Arc<FailablePlugin>,
    ) -> (
        Arc<crate::test_helpers::managers::QueryManager>,
        Arc<crate::test_helpers::managers::SourceManager>,
        crate::component_graph::ComponentGraphView,
    ) {
        let index_factory = Arc::new(crate::indexes::IndexFactory::new(
            vec![],
            std::collections::HashMap::from([(
                "persistent".to_string(),
                plugin as Arc<dyn crate::indexes::IndexBackendPlugin>,
            )]),
        ));
        let middleware_registry = Arc::new(MiddlewareTypeRegistry::new());

        let core =
            crate::test_helpers::managers::core(index_factory, middleware_registry, None).await;
        (
            Arc::new(crate::test_helpers::managers::QueryManager(core.clone())),
            Arc::new(crate::test_helpers::managers::SourceManager(core.clone())),
            core.component_graph(),
        )
    }

    /// A failure to read the configuration record is a storage fault, not
    /// evidence of a configuration change. Start must fail without touching
    /// durable state, and a retry after the fault clears must resume it.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_configuration_read_failure_fails_start_without_wiping_state() {
        let plugin = Arc::new(FailablePlugin::new());
        let (query_manager, source_manager, graph) =
            create_test_env_with_failable_backend(plugin.clone()).await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = CheckpointTestSource::new(
            drasi_core_types::ComponentName::try_new("fail-src").expect("fixture component name"),
        )
        .unwrap();
        let source_id = add_source(&source_manager, &graph, source).await.unwrap();
        source_manager
            .start_source_by_name(
                &drasi_core_types::ComponentName::try_new("fail-src")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("fail-src").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let config = create_persistent_query_config(
            drasi_core_types::ComponentName::try_new("fail-query").expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("fail-src")
                .expect("fixture component name")],
        );
        let query_id = add_query(&query_manager, &graph, config).await.unwrap();
        query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("fail-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("fail-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;
        query_manager
            .stop_query_by_name(
                &drasi_core_types::ComponentName::try_new("fail-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("fail-query").expect("fixture component name"),
            ComponentStatus::Stopped,
            std::time::Duration::from_secs(5),
        )
        .await;

        let store = plugin.get_store(&query_id).await;
        let configuration_key =
            drasi_core_types::CheckpointKey::Metadata(QUERY_CONFIGURATION.into());
        let configuration = store
            .read_checkpoint(&configuration_key)
            .await
            .unwrap()
            .and_then(|record| record.source_position)
            .expect("first start persists the current configuration");
        store
            .stage_checkpoint(
                &drasi_core_types::CheckpointKey::Source(source_id.clone()),
                42,
                None,
            )
            .await
            .unwrap();

        store.set_fail_read_configuration(true);
        let error = query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("fail-query")
                    .expect("fixture component name"),
            )
            .await
            .expect_err("an unreadable configuration record must fail start");
        let error_text = format!("{error:#}");
        assert!(
            error_text.contains(query_id.as_str())
                && error_text.contains("cannot read its configuration"),
            "start must report the storage fault against the query ID, got: {error_text}"
        );
        store.set_fail_read_configuration(false);

        let preserved = |label: &'static str| {
            let store = store.clone();
            let configuration = configuration.clone();
            let configuration_key = configuration_key.clone();
            let source_id = source_id.clone();
            async move {
                assert_eq!(
                    store
                        .read_checkpoint(&drasi_core_types::CheckpointKey::Source(source_id))
                        .await
                        .unwrap()
                        .map(|checkpoint| checkpoint.sequence),
                    Some(42),
                    "{label}: committed checkpoints must survive a configuration read fault"
                );
                assert_eq!(
                    store
                        .read_checkpoint(&configuration_key)
                        .await
                        .unwrap()
                        .and_then(|record| record.source_position),
                    Some(configuration),
                    "{label}: the stored configuration must not be rewritten"
                );
            }
        };
        preserved("after the failed start").await;

        query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("fail-query")
                    .expect("fixture component name"),
            )
            .await
            .expect("start is retryable once storage recovers");
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("fail-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;
        preserved("after the retried start").await;
    }

    /// Checkpoint-clear failure must retain an incomplete reset, not authorize
    /// recovery against a partially rebuilt query.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_clear_checkpoints_failure_retains_incomplete_reset() {
        let plugin = Arc::new(FailablePlugin::new());
        let (query_manager, source_manager, graph) =
            create_test_env_with_failable_backend(plugin.clone()).await;
        let mut event_rx = graph.subscribe().unwrap();

        // Add and start source
        let source = CheckpointTestSource::new(
            drasi_core_types::ComponentName::try_new("clear-fail-src")
                .expect("fixture component name"),
        )
        .unwrap();
        let source_id = add_source(&source_manager, &graph, source).await.unwrap();
        source_manager
            .start_source_by_name(
                &drasi_core_types::ComponentName::try_new("clear-fail-src")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("clear-fail-src").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let query_id =
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000406")
                .expect("fixture UUID");
        let store = plugin.get_store(&query_id).await;
        change_stored_configuration(
            &*store,
            query_id.clone(),
            drasi_core_types::ComponentName::try_new("clear-fail-query")
                .expect("fixture component name"),
            source_id.clone(),
        )
        .await;
        store
            .stage_checkpoint(
                &drasi_core_types::CheckpointKey::Source(source_id),
                10,
                None,
            )
            .await
            .unwrap();

        // Make clear_checkpoints fail
        store.set_fail_clear_checkpoints(true);

        let mut config = create_persistent_query_config(
            drasi_core_types::ComponentName::try_new("clear-fail-query")
                .expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("clear-fail-src")
                .expect("fixture component name")],
        );
        config.id = Some(query_id.clone());
        config.recovery_policy = Some(crate::RecoveryPolicy::AutoReset);
        add_query(&query_manager, &graph, config).await.unwrap();
        let result = query_manager
            .start_query_and_wait_by_name(
                &drasi_core_types::ComponentName::try_new("clear-fail-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(
            result.is_err(),
            "start_query must fail when resetting changed configuration cannot clear checkpoints"
        );

        assert_eq!(
            plugin.reset_marker(&query_id).await["in_progress"],
            true,
            "incomplete rebuilds must remain fenced by the current reset marker"
        );
    }

    /// When wiping output fails on configuration change, start is aborted
    /// rather than proceeding against leftover durable output.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_reset_output_failure_on_configuration_change_aborts_start() {
        let plugin = Arc::new(FailablePlugin::new());
        let (query_manager, source_manager, graph) =
            create_test_env_with_failable_backend(plugin.clone()).await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = CheckpointTestSource::new(
            drasi_core_types::ComponentName::try_new("wipe-fail-src")
                .expect("fixture component name"),
        )
        .unwrap();
        let source_id = add_source(&source_manager, &graph, source).await.unwrap();
        source_manager
            .start_source_by_name(
                &drasi_core_types::ComponentName::try_new("wipe-fail-src")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("wipe-fail-src").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let query_id =
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000434")
                .expect("fixture UUID");
        let store = plugin.get_store(&query_id).await;
        change_stored_configuration(
            &*store,
            query_id.clone(),
            drasi_core_types::ComponentName::try_new("wipe-fail-query")
                .expect("fixture component name"),
            source_id.clone(),
        )
        .await;
        store
            .stage_checkpoint(
                &drasi_core_types::CheckpointKey::Source(source_id),
                10,
                None,
            )
            .await
            .unwrap();
        store.set_fail_write_result_sequence(true);

        let mut config = create_persistent_query_config(
            drasi_core_types::ComponentName::try_new("wipe-fail-query")
                .expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("wipe-fail-src")
                .expect("fixture component name")],
        );
        config.id = Some(query_id);
        config.recovery_policy = Some(crate::RecoveryPolicy::AutoReset);
        add_query(&query_manager, &graph, config).await.unwrap();
        let result = query_manager
            .start_query_and_wait_by_name(
                &drasi_core_types::ComponentName::try_new("wipe-fail-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(
            result.is_err(),
            "start_query must fail when resetting changed configuration cannot clear output"
        );
        let msg = format!("{}", result.unwrap_err());
        assert!(
            msg.contains("wipe durable output") || msg.contains("result sequence"),
            "Error should mention the output wipe failure: {msg}"
        );
    }

    /// If output wipe fails after `clear_checkpoints`, retry must still clear
    /// leftover graph indexes (first-run path used to skip that).
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_wipe_failure_then_restart_clears_stale_indexes() {
        let plugin = Arc::new(FailablePlugin::new());
        let (query_manager, source_manager, graph) =
            create_test_env_with_failable_backend(plugin.clone()).await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = CheckpointTestSource::new(
            drasi_core_types::ComponentName::try_new("stale-idx-src")
                .expect("fixture component name"),
        )
        .unwrap();
        let source_id = add_source(&source_manager, &graph, source).await.unwrap();
        source_manager
            .start_source_by_name(
                &drasi_core_types::ComponentName::try_new("stale-idx-src")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("stale-idx-src").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let mut config = create_persistent_query_config(
            drasi_core_types::ComponentName::try_new("stale-idx-query")
                .expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("stale-idx-src")
                .expect("fixture component name")],
        );
        config.recovery_policy = Some(crate::RecoveryPolicy::AutoReset);
        let query_id = add_query(&query_manager, &graph, config).await.unwrap();
        query_manager
            .start_query_and_wait_by_name(
                &drasi_core_types::ComponentName::try_new("stale-idx-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("stale-idx-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let element_index = plugin.get_element_index(&query_id).await;
        let element = drasi_core::models::Element::Node {
            metadata: drasi_core::models::ElementMetadata {
                reference: drasi_core::models::ElementReference::new("stale-idx-src", "leftover"),
                labels: Arc::new([Arc::from("Person")]),
                effective_from: 1,
            },
            properties: drasi_core::models::ElementPropertyMap::new(),
        };
        element_index.set_element(&element, &vec![]).await.unwrap();
        query_manager
            .stop_query_by_name(
                &drasi_core_types::ComponentName::try_new("stale-idx-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("stale-idx-query").expect("fixture component name"),
            ComponentStatus::Stopped,
            std::time::Duration::from_secs(5),
        )
        .await;

        let store = plugin.get_store(&query_id).await;
        change_stored_configuration(
            &*store,
            query_id,
            drasi_core_types::ComponentName::try_new("stale-idx-query")
                .expect("fixture component name"),
            source_id,
        )
        .await;
        store.set_fail_write_result_sequence(true);
        let failed = query_manager
            .start_query_and_wait_by_name(
                &drasi_core_types::ComponentName::try_new("stale-idx-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(failed.is_err(), "wipe failure should abort start");

        store.set_fail_write_result_sequence(false);
        query_manager
            .start_query_and_wait_by_name(
                &drasi_core_types::ComponentName::try_new("stale-idx-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("stale-idx-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let leftover = element_index
            .get_element(element.get_reference())
            .await
            .unwrap();
        assert!(
            leftover.is_none(),
            "retry after a failed wipe must clear leftover graph indexes"
        );
    }

    /// A failed index clear must not let recovery hydrate a half-reset query.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_configuration_change_index_clear_failure_fences_recovery() {
        let plugin = Arc::new(FailablePlugin::new());
        let (query_manager, source_manager, graph) =
            create_test_env_with_failable_backend(plugin.clone()).await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = CheckpointTestSource::new(
            drasi_core_types::ComponentName::try_new("mismatch-idx-src")
                .expect("fixture component name"),
        )
        .unwrap();
        let source_id = add_source(&source_manager, &graph, source).await.unwrap();
        source_manager
            .start_source_by_name(
                &drasi_core_types::ComponentName::try_new("mismatch-idx-src")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("mismatch-idx-src").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let mut config = create_persistent_query_config(
            drasi_core_types::ComponentName::try_new("mismatch-idx-query")
                .expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("mismatch-idx-src")
                .expect("fixture component name")],
        );
        config.recovery_policy = Some(crate::RecoveryPolicy::AutoReset);
        let query_id = add_query(&query_manager, &graph, config).await.unwrap();
        query_manager
            .start_query_and_wait_by_name(
                &drasi_core_types::ComponentName::try_new("mismatch-idx-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("mismatch-idx-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let element_index = plugin.get_element_index(&query_id).await;
        let element = drasi_core::models::Element::Node {
            metadata: drasi_core::models::ElementMetadata {
                reference: drasi_core::models::ElementReference::new(
                    "mismatch-idx-src",
                    "stale-after-hash",
                ),
                labels: Arc::new([Arc::from("Person")]),
                effective_from: 1,
            },
            properties: drasi_core::models::ElementPropertyMap::new(),
        };
        element_index.set_element(&element, &vec![]).await.unwrap();
        query_manager
            .stop_query_by_name(
                &drasi_core_types::ComponentName::try_new("mismatch-idx-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("mismatch-idx-query").expect("fixture component name"),
            ComponentStatus::Stopped,
            std::time::Duration::from_secs(5),
        )
        .await;

        let store = plugin.get_store(&query_id).await;
        let configuration_key =
            drasi_core_types::CheckpointKey::Metadata(QUERY_CONFIGURATION.into());
        assert!(store
            .read_checkpoint(&configuration_key)
            .await
            .unwrap()
            .is_some());
        change_stored_configuration(
            &*store,
            query_id.clone(),
            drasi_core_types::ComponentName::try_new("mismatch-idx-query")
                .expect("fixture component name"),
            source_id,
        )
        .await;
        element_index.set_fail_clear(true);

        let failed = query_manager
            .start_query_and_wait_by_name(
                &drasi_core_types::ComponentName::try_new("mismatch-idx-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(
            failed.is_err(),
            "index clear failure on mismatch should abort start"
        );
        assert_eq!(plugin.reset_marker(&query_id).await["in_progress"], true);

        element_index.set_fail_clear(false);
        query_manager
            .start_query_and_wait_by_name(
                &drasi_core_types::ComponentName::try_new("mismatch-idx-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("mismatch-idx-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let leftover = element_index
            .get_element(element.get_reference())
            .await
            .unwrap();
        assert!(
            leftover.is_none(),
            "retry after mismatch index-clear failure must not hydrate leftover graph indexes"
        );
    }

    /// AutoReset resume (in-progress marker) must adopt persisted generation
    /// before reset, or it writes generation 1 over N.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_autoreset_resume_adopts_persisted_generation() {
        let plugin = Arc::new(FailablePlugin::new());
        let (query_manager, source_manager, graph) =
            create_test_env_with_failable_backend(plugin.clone()).await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = CheckpointTestSource::new(
            drasi_core_types::ComponentName::try_new("autoreset-gen-src")
                .expect("fixture component name"),
        )
        .unwrap();
        add_source(&source_manager, &graph, source).await.unwrap();
        source_manager
            .start_source_by_name(
                &drasi_core_types::ComponentName::try_new("autoreset-gen-src")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("autoreset-gen-src").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let mut config = create_persistent_query_config(
            drasi_core_types::ComponentName::try_new("autoreset-gen-query")
                .expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("autoreset-gen-src")
                .expect("fixture component name")],
        );
        config.recovery_policy = Some(crate::RecoveryPolicy::AutoReset);
        let query_id = add_query(&query_manager, &graph, config).await.unwrap();
        query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("autoreset-gen-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("autoreset-gen-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;
        query_manager
            .stop_query_by_name(
                &drasi_core_types::ComponentName::try_new("autoreset-gen-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("autoreset-gen-query").expect("fixture component name"),
            ComponentStatus::Stopped,
            std::time::Duration::from_secs(5),
        )
        .await;

        let store = plugin.get_store(&query_id).await;
        store
            .write_output_generation(
                &drasi_core_types::OutputPartition::Component(query_id.clone()),
                5,
            )
            .await
            .unwrap();
        plugin
            .get_indexes(&query_id)
            .await
            .retained
            .outbox
            .append(
                &query_reset_key(&query_id),
                1,
                &serde_json::to_vec(&serde_json::json!({
                    "sequence": 0, "in_progress": true, "generation": 5,
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        store.set_fail_clear_checkpoints(true);

        let failed = query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("autoreset-gen-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(
            failed.is_err(),
            "injected clear_checkpoints failure should abort AutoReset resume"
        );

        let generation = store
            .read_output_generation(&drasi_core_types::OutputPartition::Component(query_id))
            .await
            .unwrap();
        assert_eq!(
            generation,
            Some(6),
            "AutoReset resume must persist persisted_generation + 1, not restart at 1"
        );
    }

    /// Test: `teardown_query` fails when checkpoint clearing fails so delete-and-recreate
    /// cannot silently leave old source checkpoints behind.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_teardown_fails_when_clear_checkpoints_fails() {
        let plugin = Arc::new(FailablePlugin::new());
        let (query_manager, source_manager, graph) =
            create_test_env_with_failable_backend(plugin.clone()).await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = CheckpointTestSource::new(
            drasi_core_types::ComponentName::try_new("teardown-fail-src")
                .expect("fixture component name"),
        )
        .unwrap();
        let source_id = add_source(&source_manager, &graph, source).await.unwrap();
        source_manager
            .start_source_by_name(
                &drasi_core_types::ComponentName::try_new("teardown-fail-src")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("teardown-fail-src").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let config = create_persistent_query_config(
            drasi_core_types::ComponentName::try_new("teardown-fail-query")
                .expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("teardown-fail-src")
                .expect("fixture component name")],
        );
        let query_id = add_query(&query_manager, &graph, config).await.unwrap();
        query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("teardown-fail-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("teardown-fail-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let store = plugin.get_store(&query_id).await;
        store
            .stage_checkpoint(
                &drasi_core_types::CheckpointKey::Source(source_id.clone()),
                7,
                None,
            )
            .await
            .unwrap();
        store.set_fail_clear_checkpoints(true);

        let result = query_manager
            .teardown_query_by_name(
                &drasi_core_types::ComponentName::try_new("teardown-fail-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(
            result.is_err(),
            "teardown_query should fail when clear_checkpoints fails"
        );
        let msg = format!("{}", result.unwrap_err());
        assert!(
            msg.contains("clear checkpoints"),
            "Error should mention checkpoint cleanup: {msg}"
        );

        assert_eq!(
            plugin.reset_marker(&query_id).await["in_progress"],
            true,
            "Removal must persist reset-in-progress before checkpoint clear"
        );
        let cp = store
            .read_checkpoint(&drasi_core_types::CheckpointKey::Source(source_id))
            .await
            .unwrap();
        assert!(
            cp.is_some(),
            "Source checkpoint must remain when checkpoint clear fails on removal"
        );
    }

    /// If archive clear fails after element clear, removal must already have
    /// marked reset-in-progress so recreate cannot resume old checkpoints
    /// against a half-wiped graph.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_teardown_archive_clear_failure_marks_reset_in_progress() {
        let plugin = Arc::new(FailablePlugin::new());
        let (query_manager, source_manager, graph) =
            create_test_env_with_failable_backend(plugin.clone()).await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = CheckpointTestSource::new(
            drasi_core_types::ComponentName::try_new("archive-fail-src")
                .expect("fixture component name"),
        )
        .unwrap();
        let source_id = add_source(&source_manager, &graph, source).await.unwrap();
        source_manager
            .start_source_by_name(
                &drasi_core_types::ComponentName::try_new("archive-fail-src")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("archive-fail-src").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let config = create_persistent_query_config(
            drasi_core_types::ComponentName::try_new("archive-fail-query")
                .expect("fixture component name"),
            vec![drasi_core_types::ComponentName::try_new("archive-fail-src")
                .expect("fixture component name")],
        );
        let query_id = add_query(&query_manager, &graph, config).await.unwrap();
        query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("archive-fail-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("archive-fail-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let store = plugin.get_store(&query_id).await;
        store
            .stage_checkpoint(
                &drasi_core_types::CheckpointKey::Source(source_id.clone()),
                7,
                None,
            )
            .await
            .unwrap();
        plugin
            .get_element_index(&query_id)
            .await
            .set_fail_clear_archive(true);

        let result = query_manager
            .teardown_query_by_name(
                &drasi_core_types::ComponentName::try_new("archive-fail-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(
            result.is_err(),
            "teardown_query should fail when archive clear fails"
        );

        assert_eq!(
            plugin.reset_marker(&query_id).await["in_progress"],
            true,
            "archive-clear failure must leave reset-in-progress"
        );
        let cp = store
            .read_checkpoint(&drasi_core_types::CheckpointKey::Source(source_id))
            .await
            .unwrap();
        assert!(
            cp.is_some(),
            "source checkpoint must remain until removal cleanup finishes"
        );
    }
}

// ============================================================================
// Orchestration & Recovery tests (issue #371)
// ============================================================================

#[cfg(test)]
mod orchestration_tests {

    use drasi_core::middleware::MiddlewareTypeRegistry;
    use std::sync::Arc;

    use super::tests::MockPersistentPlugin;
    use crate::channels::*;
    use crate::config::{QueryConfig, QueryInputConfig, QueryLanguage};
    use crate::recovery::RecoveryPolicy;
    use crate::sources::base::{SourceBase, SourceBaseParams};
    use crate::sources::Source;
    use crate::test_helpers::wait_for_component_status_by_name;

    // ========================================================================
    // Test Sources
    // ========================================================================

    /// A volatile source that does NOT support replay.
    struct VolatileTestSource {
        base: SourceBase,
    }

    impl VolatileTestSource {
        fn new(
            name: drasi_core_types::ComponentName,
        ) -> anyhow::Result<crate::test_helpers::creation::SourceFixture<Self>> {
            Ok(crate::test_helpers::creation::SourceFixture::new(
                name,
                true,
                |id| {
                    Ok(Self {
                        base: SourceBase::new(SourceBaseParams::new(id.clone()))?,
                    })
                },
            ))
        }
    }

    #[async_trait::async_trait]
    impl Source for VolatileTestSource {
        fn id(&self) -> &drasi_core_types::ComponentId {
            self.base.get_id()
        }
        fn type_name(&self) -> &str {
            "volatile-test"
        }
        fn properties(&self) -> std::collections::HashMap<String, serde_json::Value> {
            std::collections::HashMap::new()
        }
        fn supports_replay(&self) -> bool {
            false
        }
        async fn start(&self) -> anyhow::Result<()> {
            self.base
                .set_status(ComponentStatus::Starting, Some("Starting".into()))
                .await;
            self.base
                .set_status(ComponentStatus::Running, Some("Running".into()))
                .await;
            Ok(())
        }
        async fn stop(&self) -> anyhow::Result<()> {
            self.base
                .set_status(ComponentStatus::Stopping, Some("Stopping".into()))
                .await;
            self.base
                .set_status(ComponentStatus::Stopped, Some("Stopped".into()))
                .await;
            Ok(())
        }
        async fn status(&self) -> ComponentStatus {
            self.base.status_handle().get_status().await
        }
        async fn subscribe(
            &self,
            settings: crate::config::SourceSubscriptionSettings,
        ) -> anyhow::Result<SubscriptionResponse> {
            let receiver = self.base.create_streaming_receiver().await?;
            Ok(SubscriptionResponse {
                query_id: settings.query_id,
                source_id: self.id().clone(),
                receiver,
                bootstrap_receiver: None,
                position_handle: None,
                bootstrap_result_receiver: None,
            })
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        async fn bind_runtime_context(&self, context: crate::context::SourceRuntimeContext) {
            self.base.bind_runtime_context(context).await;
        }
    }

    /// A durable source that supports replay and can optionally return
    /// PositionUnavailable on subscribe (when configured).
    struct DurableTestSource {
        base: SourceBase,
        remaining_failures: Arc<std::sync::atomic::AtomicU32>,
        subscribe_count: Arc<std::sync::atomic::AtomicU32>,
    }

    struct DurableSourceFixture {
        name: drasi_core_types::ComponentName,
        remaining_failures: Arc<std::sync::atomic::AtomicU32>,
        subscribe_count: Arc<std::sync::atomic::AtomicU32>,
    }

    impl From<DurableSourceFixture>
        for crate::test_helpers::creation::SourceFixture<DurableTestSource>
    {
        fn from(fixture: DurableSourceFixture) -> Self {
            Self::new(fixture.name, true, move |id| {
                Ok(DurableTestSource {
                    base: SourceBase::new(SourceBaseParams::new(id.clone()))?,
                    remaining_failures: fixture.remaining_failures,
                    subscribe_count: fixture.subscribe_count,
                })
            })
        }
    }

    impl DurableSourceFixture {
        fn new(name: &str) -> anyhow::Result<Self> {
            Ok(Self {
                name: crate::config::ComponentName::try_new(name)?,
                remaining_failures: Arc::new(std::sync::atomic::AtomicU32::new(0)),
                subscribe_count: Arc::new(std::sync::atomic::AtomicU32::new(0)),
            })
        }

        /// Get a clone of the subscribe counter for checking from outside after the source is moved.
        fn subscribe_count_handle(&self) -> Arc<std::sync::atomic::AtomicU32> {
            self.subscribe_count.clone()
        }

        /// Set the number of times subscribe should fail with PositionUnavailable.
        /// Each call to subscribe decrements the counter; when it reaches 0, subscribe succeeds.
        fn set_fail_count(&self, count: u32) {
            self.remaining_failures
                .store(count, std::sync::atomic::Ordering::Release);
        }
    }

    #[async_trait::async_trait]
    impl Source for DurableTestSource {
        fn id(&self) -> &drasi_core_types::ComponentId {
            self.base.get_id()
        }
        fn type_name(&self) -> &str {
            "durable-test"
        }
        fn properties(&self) -> std::collections::HashMap<String, serde_json::Value> {
            std::collections::HashMap::new()
        }
        async fn start(&self) -> anyhow::Result<()> {
            self.base
                .set_status(ComponentStatus::Starting, Some("Starting".into()))
                .await;
            self.base
                .set_status(ComponentStatus::Running, Some("Running".into()))
                .await;
            Ok(())
        }
        async fn stop(&self) -> anyhow::Result<()> {
            self.base
                .set_status(ComponentStatus::Stopping, Some("Stopping".into()))
                .await;
            self.base
                .set_status(ComponentStatus::Stopped, Some("Stopped".into()))
                .await;
            Ok(())
        }
        async fn status(&self) -> ComponentStatus {
            self.base.status_handle().get_status().await
        }
        async fn subscribe(
            &self,
            settings: crate::config::SourceSubscriptionSettings,
        ) -> anyhow::Result<SubscriptionResponse> {
            self.subscribe_count
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);

            if self
                .remaining_failures
                .fetch_update(
                    std::sync::atomic::Ordering::AcqRel,
                    std::sync::atomic::Ordering::Acquire,
                    |n| if n > 0 { Some(n - 1) } else { None },
                )
                .is_ok()
            {
                return Err(crate::sources::SourceError::PositionUnavailable {
                    source_id: self.id().clone(),
                    requested: settings.resume_from.unwrap_or_default(),
                    earliest_available: None,
                }
                .into());
            }

            let receiver = self.base.create_streaming_receiver().await?;
            Ok(SubscriptionResponse {
                query_id: settings.query_id,
                source_id: self.id().clone(),
                receiver,
                bootstrap_receiver: None,
                position_handle: None,
                bootstrap_result_receiver: None,
            })
        }
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        async fn bind_runtime_context(&self, context: crate::context::SourceRuntimeContext) {
            self.base.bind_runtime_context(context).await;
        }
        async fn remove_position_handle(&self, query_id: &drasi_core_types::ComponentId) {
            self.base.remove_position_handle(query_id).await;
        }
    }

    // ========================================================================
    // Helpers
    // ========================================================================

    fn create_volatile_query_config(
        id: drasi_core_types::ComponentName,
        sources: Vec<String>,
    ) -> QueryConfig {
        QueryConfig {
            id: None,
            name: id,
            query: "MATCH (n:Person) RETURN n.name".to_string(),
            query_language: QueryLanguage::Cypher,
            middleware: vec![],
            inputs: sources
                .into_iter()
                .map(|source_id| QueryInputConfig {
                    enable_bootstrap: None,
                    nodes: vec![],
                    relations: vec![],
                    component: crate::config::ComponentReference::by_name(
                        crate::config::ComponentName::try_new(source_id)
                            .expect("fixture component name"),
                    ),
                    pipeline: vec![],
                    port: None,
                })
                .collect(),
            auto_start: false,
            joins: None,
            enable_bootstrap: false,
            priority_queue_capacity: None,
            dispatch_buffer_capacity: None,
            dispatch_mode: None,
            storage_backend: None,
            recovery_policy: None,
            outbox_capacity: 1000,
            bootstrap_timeout_secs: 300,
            result: Default::default(),
            bootstrap_provider: None,
        }
    }

    fn create_persistent_query_config(
        id: drasi_core_types::ComponentName,
        sources: Vec<String>,
        recovery_policy: Option<RecoveryPolicy>,
    ) -> QueryConfig {
        use crate::indexes::config::StorageBackendRef;
        QueryConfig {
            id: None,
            name: id,
            query: "MATCH (n:Person) RETURN n.name".to_string(),
            query_language: QueryLanguage::Cypher,
            middleware: vec![],
            inputs: sources
                .into_iter()
                .map(|source_id| QueryInputConfig {
                    enable_bootstrap: None,
                    nodes: vec![],
                    relations: vec![],
                    component: crate::config::ComponentReference::by_name(
                        crate::config::ComponentName::try_new(source_id)
                            .expect("fixture component name"),
                    ),
                    pipeline: vec![],
                    port: None,
                })
                .collect(),
            auto_start: false,
            joins: None,
            enable_bootstrap: false,
            priority_queue_capacity: None,
            dispatch_buffer_capacity: None,
            dispatch_mode: None,
            storage_backend: Some(StorageBackendRef::Named("persistent".to_string())),
            recovery_policy,
            outbox_capacity: 1000,
            bootstrap_timeout_secs: 300,
            result: Default::default(),
            bootstrap_provider: None,
        }
    }

    async fn add_source<S: Source + 'static>(
        source_manager: &crate::test_helpers::managers::SourceManager,
        _graph: &crate::component_graph::ComponentGraphView,
        source: impl Into<crate::test_helpers::creation::SourceFixture<S>>,
    ) -> anyhow::Result<()> {
        let source = source.into();
        let name = source.name().to_owned();
        source_manager.add(source).await?;
        source_manager.start_source_by_name(&name).await
    }

    async fn add_query(
        manager: &crate::test_helpers::managers::QueryManager,
        _graph: &crate::component_graph::ComponentGraphView,
        config: QueryConfig,
    ) -> anyhow::Result<()> {
        manager.declare(config).await
    }

    async fn create_test_env(
        plugin: Option<Arc<dyn crate::indexes::IndexBackendPlugin>>,
        default_recovery_policy: Option<RecoveryPolicy>,
    ) -> (
        Arc<crate::test_helpers::managers::QueryManager>,
        Arc<crate::test_helpers::managers::SourceManager>,
        crate::component_graph::ComponentGraphView,
    ) {
        let providers: std::collections::HashMap<
            String,
            Arc<dyn crate::indexes::IndexBackendPlugin>,
        > = plugin
            .map(|p| std::collections::HashMap::from([("persistent".to_string(), p)]))
            .unwrap_or_default();
        let index_factory = Arc::new(crate::indexes::IndexFactory::new(vec![], providers));
        let middleware_registry = Arc::new(MiddlewareTypeRegistry::new());

        let core = crate::test_helpers::managers::core(
            index_factory,
            middleware_registry,
            default_recovery_policy,
        )
        .await;
        (
            Arc::new(crate::test_helpers::managers::QueryManager(core.clone())),
            Arc::new(crate::test_helpers::managers::SourceManager(core.clone())),
            core.component_graph(),
        )
    }

    // ========================================================================
    // Tests
    // ========================================================================

    /// Volatile query + volatile source → no compatibility error.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_volatile_query_with_volatile_source_ok() {
        let (query_manager, source_manager, graph) = create_test_env(None, None).await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = VolatileTestSource::new(
            drasi_core_types::ComponentName::try_new("vol-src").expect("fixture component name"),
        )
        .unwrap();
        add_source(&source_manager, &graph, source).await.unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("vol-src").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let config = create_volatile_query_config(
            drasi_core_types::ComponentName::try_new("vol-query").expect("fixture component name"),
            vec!["vol-src".to_string()],
        );
        add_query(&query_manager, &graph, config).await.unwrap();

        let result = query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("vol-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(
            result.is_ok(),
            "Volatile query + volatile source should succeed: {result:?}"
        );

        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("vol-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;
        query_manager
            .stop_query_by_name(
                &drasi_core_types::ComponentName::try_new("vol-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
    }

    /// Persistent query + durable source → no compatibility error.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_persistent_query_with_durable_source_ok() {
        let plugin = Arc::new(MockPersistentPlugin::new());
        let (query_manager, source_manager, graph) = create_test_env(Some(plugin), None).await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = DurableSourceFixture::new("dur-src").unwrap();
        add_source(&source_manager, &graph, source).await.unwrap();
        wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &drasi_core_types::ComponentName::try_new("dur-src").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let config = create_persistent_query_config(
            drasi_core_types::ComponentName::try_new("persist-query")
                .expect("fixture component name"),
            vec!["dur-src".to_string()],
            None,
        );
        add_query(&query_manager, &graph, config).await.unwrap();

        let result = query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("persist-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(
            result.is_ok(),
            "Persistent + durable should succeed: {result:?}"
        );

        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("persist-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;
        query_manager
            .stop_query_by_name(
                &drasi_core_types::ComponentName::try_new("persist-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
    }

    /// Persistent query + volatile source → IncompatibleSource error.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_persistent_query_with_volatile_source_fails() {
        let plugin = Arc::new(MockPersistentPlugin::new());
        let (query_manager, source_manager, graph) = create_test_env(Some(plugin), None).await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = VolatileTestSource::new(
            drasi_core_types::ComponentName::try_new("vol-src").expect("fixture component name"),
        )
        .unwrap();
        add_source(&source_manager, &graph, source).await.unwrap();
        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("vol-src").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let config = create_persistent_query_config(
            drasi_core_types::ComponentName::try_new("incompat-query")
                .expect("fixture component name"),
            vec!["vol-src".to_string()],
            None,
        );
        add_query(&query_manager, &graph, config).await.unwrap();

        let result = query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("incompat-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(result.is_err(), "Persistent + volatile should fail");

        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("do not support replay") || err_msg.contains("IncompatibleSource"),
            "Error should mention incompatible source: {err_msg}"
        );

        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("incompat-query").expect("fixture component name"),
            ComponentStatus::Error,
            std::time::Duration::from_secs(5),
        )
        .await;
    }

    /// PositionUnavailable + Strict policy → query goes to Error state.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_position_unavailable_strict_policy_fails() {
        let plugin = Arc::new(MockPersistentPlugin::new());
        let (query_manager, source_manager, graph) = create_test_env(Some(plugin), None).await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = DurableSourceFixture::new("strict-src").unwrap();
        source.set_fail_count(u32::MAX);
        add_source(&source_manager, &graph, source).await.unwrap();
        wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &drasi_core_types::ComponentName::try_new("strict-src")
                .expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let config = create_persistent_query_config(
            drasi_core_types::ComponentName::try_new("strict-query")
                .expect("fixture component name"),
            vec!["strict-src".to_string()],
            Some(RecoveryPolicy::Strict),
        );
        add_query(&query_manager, &graph, config).await.unwrap();

        let result = query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("strict-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(result.is_err(), "Strict + PositionUnavailable should fail");

        let err_msg = format!("{:#}", result.unwrap_err());
        assert!(
            err_msg.contains("PositionUnavailable") || err_msg.contains("Strict"),
            "Error should mention PositionUnavailable or Strict: {err_msg}"
        );

        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("strict-query").expect("fixture component name"),
            ComponentStatus::Error,
            std::time::Duration::from_secs(5),
        )
        .await;
    }

    /// PositionUnavailable + AutoReset → wipes state + re-subscribes.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_position_unavailable_auto_reset_retries() {
        let plugin = Arc::new(MockPersistentPlugin::new());
        let (query_manager, source_manager, graph) = create_test_env(Some(plugin), None).await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = DurableSourceFixture::new("reset-src").unwrap();
        source.set_fail_count(1); // fail once, succeed on retry
        let sub_count = source.subscribe_count_handle();
        add_source(&source_manager, &graph, source).await.unwrap();
        wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &drasi_core_types::ComponentName::try_new("reset-src").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let config = create_persistent_query_config(
            drasi_core_types::ComponentName::try_new("reset-query")
                .expect("fixture component name"),
            vec!["reset-src".to_string()],
            Some(RecoveryPolicy::AutoReset),
        );
        add_query(&query_manager, &graph, config).await.unwrap();

        let result = query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("reset-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(
            result.is_ok(),
            "AutoReset should retry and succeed: {result:?}"
        );

        assert_eq!(
            sub_count.load(std::sync::atomic::Ordering::Acquire),
            2,
            "Source should be subscribed twice (first fail, then retry)"
        );

        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("reset-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;
        query_manager
            .stop_query_by_name(
                &drasi_core_types::ComponentName::try_new("reset-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
    }

    /// Default recovery policy (Strict) applies when neither per-query nor global is set.
    #[tokio::test]
    async fn test_default_strict_policy_when_none_configured() {
        let plugin = Arc::new(MockPersistentPlugin::new());
        let (query_manager, source_manager, graph) = create_test_env(Some(plugin), None).await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = DurableSourceFixture::new("default-src").unwrap();
        source.set_fail_count(u32::MAX);
        add_source(&source_manager, &graph, source).await.unwrap();
        wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &drasi_core_types::ComponentName::try_new("default-src")
                .expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let config = create_persistent_query_config(
            drasi_core_types::ComponentName::try_new("default-policy-query")
                .expect("fixture component name"),
            vec!["default-src".to_string()],
            None,
        );
        add_query(&query_manager, &graph, config).await.unwrap();

        let result = query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("default-policy-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(
            result.is_err(),
            "Default Strict + PositionUnavailable should fail"
        );
    }

    /// Global default AutoReset policy applies when per-query is not set.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_global_default_policy_auto_reset() {
        let plugin = Arc::new(MockPersistentPlugin::new());
        let (query_manager, source_manager, graph) =
            create_test_env(Some(plugin), Some(RecoveryPolicy::AutoReset)).await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = DurableSourceFixture::new("global-src").unwrap();
        source.set_fail_count(1); // fail once, succeed on retry
        let sub_count = source.subscribe_count_handle();
        add_source(&source_manager, &graph, source).await.unwrap();
        wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &drasi_core_types::ComponentName::try_new("global-src")
                .expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let config = create_persistent_query_config(
            drasi_core_types::ComponentName::try_new("global-policy-query")
                .expect("fixture component name"),
            vec!["global-src".to_string()],
            None, // No per-query → uses global AutoReset
        );
        add_query(&query_manager, &graph, config).await.unwrap();

        let result = query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("global-policy-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(
            result.is_ok(),
            "Global AutoReset should trigger retry: {result:?}"
        );
        assert_eq!(sub_count.load(std::sync::atomic::Ordering::Acquire), 2);

        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("global-policy-query").expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;
        query_manager
            .stop_query_by_name(
                &drasi_core_types::ComponentName::try_new("global-policy-query")
                    .expect("fixture component name"),
            )
            .await
            .unwrap();
    }

    /// Per-query policy overrides global default.
    #[tokio::test]
    async fn test_per_query_policy_overrides_global() {
        let plugin = Arc::new(MockPersistentPlugin::new());
        // Global: AutoReset, per-query: Strict → Strict wins
        let (query_manager, source_manager, graph) =
            create_test_env(Some(plugin), Some(RecoveryPolicy::AutoReset)).await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = DurableSourceFixture::new("override-src").unwrap();
        source.set_fail_count(u32::MAX);
        add_source(&source_manager, &graph, source).await.unwrap();
        wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &drasi_core_types::ComponentName::try_new("override-src")
                .expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let config = create_persistent_query_config(
            drasi_core_types::ComponentName::try_new("override-query")
                .expect("fixture component name"),
            vec!["override-src".to_string()],
            Some(RecoveryPolicy::Strict),
        );
        add_query(&query_manager, &graph, config).await.unwrap();

        let result = query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("override-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(
            result.is_err(),
            "Per-query Strict should override global AutoReset"
        );
    }

    /// AutoReset retry that fails again → Error state.
    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn test_auto_reset_double_failure_errors() {
        let plugin = Arc::new(MockPersistentPlugin::new());
        let (query_manager, source_manager, graph) = create_test_env(Some(plugin), None).await;
        let mut event_rx = graph.subscribe().unwrap();

        let source = DurableSourceFixture::new("double-fail-src").unwrap();
        source.set_fail_count(u32::MAX);
        let sub_count = source.subscribe_count_handle();
        add_source(&source_manager, &graph, source).await.unwrap();
        wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &drasi_core_types::ComponentName::try_new("double-fail-src")
                .expect("fixture component name"),
            ComponentStatus::Running,
            std::time::Duration::from_secs(5),
        )
        .await;

        let config = create_persistent_query_config(
            drasi_core_types::ComponentName::try_new("double-fail-query")
                .expect("fixture component name"),
            vec!["double-fail-src".to_string()],
            Some(RecoveryPolicy::AutoReset),
        );
        add_query(&query_manager, &graph, config).await.unwrap();

        let result = query_manager
            .start_query_by_name(
                &drasi_core_types::ComponentName::try_new("double-fail-query")
                    .expect("fixture component name"),
            )
            .await;
        assert!(
            result.is_err(),
            "Double failure should error even with AutoReset"
        );

        // Source should have been subscribed exactly twice
        assert_eq!(sub_count.load(std::sync::atomic::Ordering::Acquire), 2);

        crate::test_helpers::wait_for_component_status_by_name(
            &mut event_rx,
            &graph,
            &crate::ComponentName::try_new("double-fail-query").expect("fixture component name"),
            ComponentStatus::Error,
            std::time::Duration::from_secs(5),
        )
        .await;
    }
}
