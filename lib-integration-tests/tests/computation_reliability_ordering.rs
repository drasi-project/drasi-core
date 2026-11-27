// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{collections::BTreeMap, num::NonZeroUsize, sync::Arc, time::Duration};

use anyhow::Result;
use drasi_core::{
    computation::InMemoryComputationProvider,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_lib::{
    channels::{QueryResult, SourceEvent, SourceEventWrapper},
    computation::v1::*,
    ReactionBase, ReactionBaseParams, ReactionRecoveryPolicy,
};

/// Emits fixed envelopes on its `out` port, then stays idle.
struct Burst {
    descriptor: ComponentDescriptor,
    pending: std::collections::VecDeque<ChangeEnvelope>,
}

#[async_trait::async_trait]
impl ComputationComponent for Burst {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait::async_trait]
impl EnvelopeSource for Burst {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        match self.pending.pop_front() {
            Some(envelope) => Ok(Some(OutputEnvelope {
                port: PortId::try_new("out")?,
                envelope,
                execution_context: Default::default(),
            })),
            None => std::future::pending().await,
        }
    }
}

/// Forwards each handled input to the test.
struct Capture {
    descriptor: ComponentDescriptor,
    output: tokio::sync::mpsc::Sender<ChangeEnvelope>,
}

#[async_trait::async_trait]
impl ComputationComponent for Capture {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait::async_trait]
impl EnvelopeSink for Capture {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        self.output.send(input.envelope).await?;
        Ok(())
    }
}

#[tokio::test]
async fn backwards_timestamps_do_not_skip_unprocessed_source_changes() -> Result<()> {
    let source_id = ComponentId::try_new("70faf234-cf32-569f-881e-e0574d18ae02")?;
    let query_id = ComponentId::try_new("9f58a04b-b991-5ade-bc33-262bc0010529")?;
    let capture_id = ComponentId::try_new("1b0e3d55-5a7c-5f0e-9d9a-2f5c8f3b6a41")?;
    let mut pending = std::collections::VecDeque::new();
    for (sequence, timestamp) in [(1, 2000), (2, 1000)] {
        let wrapper = Arc::new(SourceEventWrapper::with_sequence(
            drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                .expect("fixture UUID"),
            SourceEvent::Change(SourceChange::Insert {
                element: Element::Node {
                    metadata: ElementMetadata {
                        reference: ElementReference::new("source", &sequence.to_string()),
                        labels: Arc::from([Arc::from("Item")]),
                        effective_from: timestamp as u64,
                    },
                    properties: ElementPropertyMap::default(),
                },
            }),
            chrono::DateTime::from_timestamp_millis(timestamp).unwrap(),
            sequence,
            None,
        ));
        pending.push_back(GraphChangeCodec::encode_source_event(
            wrapper,
            &source_id,
            StreamId::try_new("source/out")?,
            sequence,
            None,
        )?);
    }
    let port = |id: &ComponentId, name: &str, direction, schema| {
        ComponentDescriptor::try_new(
            id.clone(),
            vec![PortDescriptor::new(
                PortId::try_new(name)?,
                direction,
                schema,
                PipeRequirements::default(),
            )],
        )
    };
    let query_factory = lib_integration_tests::query_factory();
    let mut query = query_factory.specification_from_config(
        query_id.clone(),
        serde_json::json!({"query": "MATCH (n:Item) RETURN n", "stream": "query/out", "outbox_capacity": 8}),
    )?;
    let indexes = ResourceId::try_new("query-indexes")?;
    let catalog_id = ResourceId::try_new("query-catalog")?;
    query
        .dependencies
        .insert(Arc::from("indexes"), vec![indexes.clone()]);
    query
        .dependencies
        .insert(Arc::from("catalog"), vec![catalog_id.clone()]);
    let catalog = QueryResultsCatalog::new("order")?;
    let queue_id = ResourceId::try_new("inputs")?;
    let (output, mut received) = tokio::sync::mpsc::channel(8);
    let source_output = Endpoint::new(source_id.clone(), PortId::try_new("out")?);
    let query_output = Endpoint::new(query_id.clone(), PortId::try_new("out")?);
    let mut graph = ComputationGraph::builder("order")
        .declare_resource(ResourceSpecification {
            id: queue_id.clone(),
            role: ResourceRole::Pipe,
            ownership: ResourceOwnership::Borrowed,
            binding: "inputs".into(),
        })?
        .provide_resource(queue_id.clone(), RankedInputQueue::new(8)?.resource())?
        .declare_resource(ResourceSpecification {
            id: indexes.clone(),
            role: ResourceRole::IndexBackend,
            ownership: ResourceOwnership::Borrowed,
            binding: "query-indexes".into(),
        })?
        .provide_resource(
            indexes,
            QueryIndexProviderResource::handle(
                ResourceRole::IndexBackend,
                Arc::new(InMemoryComputationProvider),
            ),
        )?
        .declare_resource(ResourceSpecification {
            id: catalog_id.clone(),
            role: ResourceRole::QueryCatalog,
            ownership: ResourceOwnership::Borrowed,
            binding: "query-catalog".into(),
        })?
        .provide_resource(
            catalog_id,
            ResourceHandle::new(ResourceRole::QueryCatalog, Arc::new(catalog.clone())),
        )?
        .source(
            ComponentName::try_new("source")?,
            Box::new(Burst {
                descriptor: port(
                    &source_id,
                    "out",
                    PortDirection::Output,
                    GraphChangeCodec::schema().descriptor().clone(),
                )?,
                pending,
            }),
        )
        .component(ComponentName::try_new("query")?, query, query_factory)
        .sink(
            ComponentName::try_new("capture")?,
            Box::new(Capture {
                descriptor: port(
                    &capture_id,
                    "in",
                    PortDirection::Input,
                    QueryChangeCodec::schema().descriptor().clone(),
                )?,
                output,
            }),
        )
        .bind_stream(source_output.clone(), StreamId::try_new("source/out")?)
        .bind_stream(query_output.clone(), StreamId::try_new("query/out")?)
        .connect(
            EdgeDefinition::new(
                source_output,
                Endpoint::new(query_id.clone(), PortId::try_new("in")?),
            ),
            Box::new(RankedInputPipeConfig {
                queue: queue_id,
                capacity: 8,
                source_rank: 0,
                source_id: None,
                drop_when_full: false,
            }),
        )
        .connect(
            EdgeDefinition::new(
                query_output,
                Endpoint::new(capture_id, PortId::try_new("in")?),
            ),
            Box::new(BoundedPipeConfig { capacity: 8 }),
        )
        .build()?;
    let run = graph.start()?;
    let control = run.control();
    let exercise = async {
        let result = async {
            control.startup_report().await?;
            for expected in ["1", "2"] {
                let envelope = tokio::time::timeout(Duration::from_secs(5), received.recv())
                    .await?
                    .ok_or_else(|| anyhow::anyhow!("query output closed"))?;
                let [ChangeOperation::Added { after, .. }] = envelope.changes().operations() else {
                    anyhow::bail!("expected one added row for item {expected}");
                };
                let row = QueryChangeCodec::row_values_to_json(
                    &QueryChangeCodec::decode_row(after)?.values,
                );
                let metadata = row["n"]["$metadata"].as_str().unwrap_or_default();
                assert!(
                    metadata.starts_with(&format!("(source:{expected},")),
                    "{row}"
                );
            }
            assert_eq!(
                catalog
                    .snapshot(&query_id, Duration::from_secs(5))
                    .await?
                    .rows
                    .len(),
                2
            );
            Ok::<_, anyhow::Error>(())
        }
        .await;
        control.cancel();
        result
    };
    let (run, exercise) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(run, exercise)
    })
    .await?;
    exercise?;
    assert!(matches!(run, Err(GraphError::Cancelled)), "{run:?}");
    graph.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn backwards_result_timestamps_do_not_skip_reaction_side_effects() -> Result<()> {
    let base = ReactionBase::new(ReactionBaseParams::new(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-0000000000ee")
            .expect("fixture UUID"),
        vec![drasi_lib::config::ComponentReference::by_name(
            drasi_core::ComponentName::try_new("query").expect("fixture component name"),
        )],
    ));
    let (updates, _receiver) = tokio::sync::mpsc::channel(32);
    base.bind_runtime_context(drasi_lib::context::ReactionRuntimeContext::new(
        "ordering",
        drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-0000000000ee")
            .expect("fixture UUID"),
        vec![
            drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                .expect("fixture UUID"),
        ],
        Some(Arc::new(
            drasi_lib::state_store::MemoryStateStoreProvider::new(),
        )),
        updates,
        None,
    ))
    .await;
    for (sequence, timestamp) in [(1, 2000), (2, 1000), (3, 3000)] {
        base.enqueue_query_result(QueryResult {
            query_name: None,
            input_alias: None,
            query_id: drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                .expect("fixture UUID"),
            sequence,
            timestamp: chrono::DateTime::from_timestamp_millis(timestamp).unwrap(),
            results: Vec::new(),
            metadata: Default::default(),
            profiling: None,
        })
        .await?;
    }
    let seen = Arc::new(tokio::sync::Mutex::new(Vec::new()));
    let finished = Arc::new(tokio::sync::Notify::new());
    let handled = seen.clone();
    let done = finished.clone();
    let run = base.run_standard_loop(
        base.create_shutdown_channel().await,
        Default::default(),
        ReactionRecoveryPolicy::Strict,
        move |event| {
            let handled = handled.clone();
            let done = done.clone();
            async move {
                handled.lock().await.push(event.sequence);
                if event.sequence == 3 {
                    done.notify_one();
                }
                Ok(())
            }
        },
    );
    let stop = async {
        tokio::time::timeout(Duration::from_secs(3), finished.notified()).await?;
        base.stop_common().await
    };
    let (run, stop) = tokio::join!(run, stop);
    run?;
    stop?;
    assert_eq!(*seen.lock().await, [1, 2, 3]);
    assert_eq!(
        base.read_checkpoint(
            &drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                .expect("fixture UUID")
        )
        .await?
        .unwrap()
        .sequence,
        3
    );
    Ok(())
}

#[tokio::test]
async fn wal_subscription_recovers_without_a_native_cursor_and_reports_real_gaps() -> Result<()> {
    use drasi_lib::{
        sources::{SourceBase, SourceBaseParams, SourceError},
        wal::{WalProvider, WriteAheadLogConfig},
    };
    let directory = tempfile::tempdir()?;
    let wal = drasi_wal_redb::RedbWalProvider::new(directory.path());
    wal.register(
        &drasi_core::interface::StorageScope::default(),
        &drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
            .expect("fixture UUID"),
        WriteAheadLogConfig::default(),
    )
    .await?;
    let change = SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("source", "one"),
                labels: Arc::from([Arc::from("Item")]),
                effective_from: 1,
            },
            properties: ElementPropertyMap::default(),
        },
    };
    let source_id = drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
        .expect("fixture UUID");
    assert_eq!(
        wal.append(
            &drasi_core::interface::StorageScope::default(),
            &source_id,
            &change
        )
        .await?,
        1
    );
    let base = SourceBase::new(SourceBaseParams::new(
        drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
            .expect("fixture UUID"),
    ))?;
    let settings = drasi_lib::SourceSubscriptionSettings {
        source_id: drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
            .expect("fixture UUID"),
        query_id: drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
            .expect("fixture UUID"),
        enable_bootstrap: false,
        nodes: Default::default(),
        relations: Default::default(),
        resume_from: None,
        resume_sequence: Some(0),
        request_position_handle: true,
    };
    let mut subscription = base.subscribe_with_wal(&settings, &wal, "test").await?;
    let replayed =
        tokio::time::timeout(Duration::from_secs(3), subscription.receiver.recv()).await??;
    assert_eq!(replayed.sequence, 1);
    assert_eq!(
        replayed.source_position,
        Some(bytes::Bytes::copy_from_slice(&1u64.to_be_bytes()))
    );
    assert!(matches!(&replayed.event, SourceEvent::Change(actual) if actual == &change));
    wal.prune_up_to(
        &drasi_core::interface::StorageScope::default(),
        &drasi_core::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
            .expect("fixture UUID"),
        1,
    )
    .await?;
    assert_eq!(
        wal.append(
            &drasi_core::interface::StorageScope::default(),
            &source_id,
            &change
        )
        .await?,
        2
    );
    let error = match base.subscribe_with_wal(&settings, &wal, "test").await {
        Ok(_) => anyhow::bail!("pruned history must not turn into an empty successful replay"),
        Err(error) => error,
    };
    assert!(matches!(
        error.downcast_ref::<SourceError>(),
        Some(SourceError::PositionUnavailable { .. })
    ));
    base.stop_common().await?;
    Ok(())
}

#[allow(dead_code)]
mod lifecycle_contexts {
    use drasi_lib::computation::v1::{
        CancellationToken, DisposeContext, DisposeReason, InitializeContext, OperationScope,
        PauseContext, ResumeContext, StartContext, StateIntent, StopContext, StopMode,
    };

    fn scope() -> OperationScope {
        OperationScope::new("test", "component", 1, None, CancellationToken::new())
    }

    pub fn initialize() -> InitializeContext {
        InitializeContext::new(scope())
    }

    pub fn start() -> StartContext {
        StartContext::new(scope())
    }

    pub fn pause() -> PauseContext {
        PauseContext::new(scope())
    }

    pub fn resume() -> ResumeContext {
        ResumeContext::new(scope())
    }

    pub fn stop() -> StopContext {
        StopContext::new(scope(), StopMode::Drain)
    }

    pub fn dispose() -> DisposeContext {
        DisposeContext::new(scope(), DisposeReason::Shutdown, StateIntent::Preserve, 1)
            .expect("shutdown preserves state")
    }

    pub fn erase() -> DisposeContext {
        DisposeContext::new(scope(), DisposeReason::Removal, StateIntent::Erase, 1)
            .expect("removal may erase state")
    }
}
