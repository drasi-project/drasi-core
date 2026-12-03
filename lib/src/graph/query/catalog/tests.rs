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

use super::*;
use crate::test_helpers::lifecycle_contexts;
use drasi_contracts::{QueryDescription, QueryOutputView, QueryViewProvider};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, Ordering};

struct PausedQueryReader {
    description: QueryDescription,
    reader: Arc<crate::graph::query_output::QueryOutputProvider>,
    pause_head: AtomicBool,
    pause_reads: AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl QueryViewProvider for PausedQueryReader {
    fn description(&self) -> QueryDescription {
        self.description.clone()
    }

    async fn query_head(&self) -> std::result::Result<(OutputCursor, u64), OutputReadError> {
        let head = self.reader.query_head();
        if self.pause_head.swap(false, Ordering::AcqRel) {
            self.entered.notify_one();
            self.release.notified().await;
        }
        head
    }

    async fn query_snapshot(&self) -> std::result::Result<(OutputSnapshot, u64), OutputReadError> {
        if self.pause_reads.load(Ordering::Acquire) {
            std::future::pending::<()>().await;
        }
        self.reader.query_snapshot()
    }

    async fn query_view(
        &self,
    ) -> std::result::Result<(OutputCursor, QueryOutputView), OutputReadError> {
        if self.pause_reads.load(Ordering::Acquire) {
            std::future::pending::<()>().await;
        }
        self.reader.query_view_with_cursor()
    }

    async fn query_replay(
        &self,
        after: &OutputCursor,
    ) -> std::result::Result<(OutputReplay, u64), OutputReadError> {
        if self.pause_reads.load(Ordering::Acquire) {
            std::future::pending::<()>().await;
        }
        self.reader.query_replay(after)
    }
}

async fn asynchronous_catalog() -> anyhow::Result<(
    ContinuousQueryTransformer,
    QueryResultsCatalog,
    Arc<QueryApi>,
    Arc<PausedQueryReader>,
)> {
    let definition = ContinuousQueryDefinition {
        graph_id: "asynchronous-reader".into(),
        id: crate::test_helpers::component_id(46),
        query: "MATCH (n:Item) RETURN n.value AS value".into(),
        language: GraphQueryLanguage::Cypher,
        output_stream: StreamId::try_new("query/out")?,
        outbox_capacity: NonZeroUsize::new(8).unwrap(),
    };
    let execution = QueryExecutionSettings::default();
    let description = QueryDescription {
        graph_id: definition.graph_id.clone(),
        query: definition.query.clone(),
        language: definition.language,
        output_stream: definition.output_stream.clone(),
        outbox_capacity: definition.outbox_capacity,
        bootstrap: false,
        auto_reset: false,
        volatile: true,
        configuration_hash: definition.configuration_hash(&execution)?,
        execution,
    };
    let catalog = QueryResultsCatalog::new(definition.graph_id.as_str())?;
    let mut query = ContinuousQueryTransformer::new(
        definition,
        Arc::new(drasi_core::graph::InMemoryIndexProvider),
    )
    .await?;
    query.start(&lifecycle_contexts::start()).await?;
    let provider = Arc::new(PausedQueryReader {
        reader: crate::graph::query_output::QueryOutputProvider::new(
            &query.results(),
            &description.output_stream,
        ),
        description,
        pause_head: AtomicBool::new(true),
        pause_reads: AtomicBool::new(false),
        entered: tokio::sync::Notify::new(),
        release: tokio::sync::Notify::new(),
    });
    let api = QueryApi::from_reader(
        crate::test_helpers::component_id(46),
        provider.clone(),
        None,
    )?
    .with_graph_result_catalog(catalog.clone(), crate::DispatchMode::Channel, 1)?;
    Ok((query, catalog, api, provider))
}

async fn first_output(query: &mut ContinuousQueryTransformer) -> anyhow::Result<ChangeEnvelope> {
    use drasi_core::models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
    };
    Ok(query
        .transform(InputEnvelope {
            port: PortId::try_new("in")?,
            execution_context: Default::default(),
            envelope: GraphChangeCodec::encode_change(
                SourceChange::Insert {
                    element: Element::Node {
                        metadata: ElementMetadata {
                            reference: ElementReference::new("source", "one"),
                            labels: Arc::from([Arc::from("Item")]),
                            effective_from: 1,
                        },
                        properties: ElementPropertyMap::from(serde_json::json!({"value": 1})),
                    },
                },
                StreamId::try_new("source/out")?,
                1,
                None,
            )?,
        })
        .await?
        .remove(0)
        .envelope)
}

#[tokio::test]
async fn asynchronous_subscription_attaches_before_sampling_its_head() -> anyhow::Result<()> {
    let (mut query, catalog, _api, provider) = asynchronous_catalog().await?;
    let query_id = drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
        .expect("fixture UUID");
    let mut attaching = Box::pin(catalog.subscribe_query_at_head(&query_id));
    tokio::select! {
        result = &mut attaching => anyhow::bail!("head did not pause: {}", result.is_ok()),
        _ = provider.entered.notified() => {}
    }
    assert_eq!(catalog.0.state.lock().unwrap().subscribers.len(), 1);
    catalog.publish(first_output(&mut query).await?).await?;
    provider.release.notify_one();
    let (mut subscription, head) = attaching.await?;
    assert_eq!(head, 0);
    let delivered =
        tokio::time::timeout(Duration::from_secs(1), subscription.receive_after_head()).await??;
    assert_eq!(QueryChangeCodec::query_sequence(&delivered)?, 1);
    query.stop(&lifecycle_contexts::stop()).await?;
    Ok(())
}

/// Released observers never hold a publication: a full bounded subscriber
/// lags instead, reads its buffer, then the typed gap, and receives nothing
/// after the gap until it has observed it; a reading subscriber loses nothing.
#[tokio::test]
async fn released_observers_lag_a_full_subscriber_in_order() -> anyhow::Result<()> {
    let (mut query, catalog, _api, provider) = asynchronous_catalog().await?;
    provider.pause_head.store(false, Ordering::Release);
    let query_id = crate::test_helpers::component_id(46);
    let (mut full, _) = catalog.subscribe_query_at_head(&query_id).await?;
    let (mut reading, _) = catalog.subscribe_query_at_head(&query_id).await?;
    let observers = ObserverGate::new();
    let first = first_output(&mut query).await?;
    let second = first.clone();
    catalog.publish_observed(first.clone(), &observers).await?;
    reading.receive().await?;

    // Unreleased, the full subscriber backpressures publication; a release
    // wakes that same publication without waiting for the reader.
    let mut blocked = Box::pin(catalog.publish_observed(second.clone(), &observers));
    tokio::select! {
        result = &mut blocked => anyhow::bail!("publication did not backpressure: {result:?}"),
        () = tokio::time::sleep(Duration::from_millis(50)) => {}
    }
    observers.release_observers();
    tokio::time::timeout(Duration::from_secs(1), blocked).await??;
    reading.receive().await?;
    tokio::time::timeout(
        Duration::from_secs(1),
        catalog.publish_observed(second.clone(), &observers),
    )
    .await??;
    reading.receive().await?;
    observers.reclaim_observers();
    // Still lagging: skipped (not delivered after the gap) without waiting.
    tokio::time::timeout(
        Duration::from_secs(1),
        catalog.publish_observed(second.clone(), &observers),
    )
    .await??;
    reading.receive().await?;

    full.receive().await?;
    let gap = full
        .receive()
        .await
        .expect_err("the gap is reported after the buffer");
    assert!(matches!(
        gap.downcast_ref::<tokio::sync::broadcast::error::RecvError>(),
        Some(tokio::sync::broadcast::error::RecvError::Lagged(3))
    ));
    catalog.publish_observed(second, &observers).await?;
    full.receive().await?;
    reading.receive().await?;
    query.stop(&lifecycle_contexts::stop()).await?;
    Ok(())
}

#[tokio::test]
async fn cancelled_subscription_head_releases_its_channel() -> anyhow::Result<()> {
    let (mut query, catalog, _api, provider) = asynchronous_catalog().await?;
    let query_id = drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
        .expect("fixture UUID");
    let mut attaching = Box::pin(catalog.subscribe_query_at_head(&query_id));
    tokio::select! {
        result = &mut attaching => anyhow::bail!("head did not pause: {}", result.is_ok()),
        _ = provider.entered.notified() => {}
    }
    drop(attaching);
    assert!(catalog.0.state.lock().unwrap().subscribers.is_empty());
    tokio::time::timeout(
        Duration::from_secs(1),
        catalog.publish(first_output(&mut query).await?),
    )
    .await??;
    query.stop(&lifecycle_contexts::stop()).await?;
    Ok(())
}

#[tokio::test]
async fn subscription_rejects_a_new_volatile_epoch_even_with_the_same_generation(
) -> anyhow::Result<()> {
    let (mut query, catalog, api, provider) = asynchronous_catalog().await?;
    provider.pause_head.store(false, Ordering::Release);
    let (subscription, _) = catalog
        .subscribe_query_at_head(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                .expect("fixture UUID"),
        )
        .await?;
    let head = subscription.head()?;
    api.validate_subscription(&head).await?;
    let (cursor, generation) = provider.reader.query_head()?;
    let producer = cursor.producer();
    query.output_owner().state.write().unwrap().producer = Some(GraphProducerIdentity::volatile(
        producer.construction_scope().to_owned(),
        producer.graph_id().to_owned(),
        producer.component_id().clone(),
        producer.stream().clone(),
    )?);
    assert_eq!(provider.reader.query_head()?.1, generation);
    assert!(api.validate_subscription(&head).await.is_err());
    query.stop(&lifecycle_contexts::stop()).await?;
    Ok(())
}

#[tokio::test]
async fn catalogue_read_deadlines_include_remote_read_time() -> anyhow::Result<()> {
    let (mut query, catalog, _api, provider) = asynchronous_catalog().await?;
    provider.pause_head.store(false, Ordering::Release);
    provider.pause_reads.store(true, Ordering::Release);
    let deadline = Duration::from_millis(10);
    let error = tokio::time::timeout(
        Duration::from_secs(1),
        catalog.snapshot(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                .expect("fixture UUID"),
            deadline,
        ),
    )
    .await?
    .err()
    .expect("snapshot ignored its deadline");
    assert!(error.is::<tokio::time::error::Elapsed>());
    let error = tokio::time::timeout(
        Duration::from_secs(1),
        catalog.replay(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                .expect("fixture UUID"),
            0,
            deadline,
        ),
    )
    .await?
    .expect_err("replay ignored its deadline");
    assert!(error.is::<tokio::time::error::Elapsed>());
    assert!(matches!(
        catalog
            .outbox_response(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                    .expect("fixture UUID"),
                0,
                deadline
            )
            .await,
        Err(crate::query_results::FetchError::TimedOut)
    ));
    query.stop(&lifecycle_contexts::stop()).await?;
    Ok(())
}

#[tokio::test]
async fn fresh_query_subscription_filters_replayed_output_by_logical_sequence() -> anyhow::Result<()>
{
    use drasi_core::models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
    };
    for mode in [crate::DispatchMode::Channel, crate::DispatchMode::Broadcast] {
        let catalog = QueryResultsCatalog::new("subscription-head")?;
        let stream = StreamId::try_new("query/out")?;
        let query_id = ComponentId::generate();
        let config = crate::Query::cypher(
            drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        )
        .query("MATCH (n:Person) RETURN n.name AS name")
        .with_outbox_capacity(8)
        .enable_bootstrap(false)
        .build()?
        .with_assigned_id(query_id.clone());
        let mut config = config;
        config.dispatch_mode = Some(mode);
        let mut query = ContinuousQueryTransformer::new(
            ContinuousQueryDefinition {
                graph_id: "subscription-head".into(),
                id: query_id.clone(),
                query: config.query.clone(),
                language: GraphQueryLanguage::Cypher,
                output_stream: stream.clone(),
                outbox_capacity: NonZeroUsize::new(8).unwrap(),
            },
            Arc::new(drasi_core::graph::InMemoryIndexProvider),
        )
        .await?
        .with_query_configuration(config)?
        .with_result_catalog(&catalog)?;
        query.start(&lifecycle_contexts::start()).await?;
        let input = |sequence, name: &str| -> anyhow::Result<InputEnvelope> {
            Ok(InputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("in")?,
                envelope: GraphChangeCodec::encode_change(
                    SourceChange::Insert {
                        element: Element::Node {
                            metadata: ElementMetadata {
                                reference: ElementReference::new("source", name),
                                labels: vec!["Person".into()].into(),
                                effective_from: sequence,
                            },
                            properties: ElementPropertyMap::from(
                                serde_json::json!({ "name": name }),
                            ),
                        },
                    },
                    StreamId::try_new("source/out")?,
                    sequence,
                    None,
                )?,
            })
        };
        let first = query
            .transform(input(1, "Alice")?)
            .await?
            .remove(0)
            .envelope;
        let (mut subscription, head) = catalog.subscribe_query_at_head(&query_id).await?;
        assert_eq!(head, 1);
        let second = query.transform(input(2, "Bob")?).await?.remove(0).envelope;
        for (envelope, transport) in [(&first, 99), (&second, 100)] {
            catalog
                .publish(envelope.derive(
                    emission_id(&stream, transport)?,
                    envelope.changes().clone(),
                    SystemMetadata::new(stream.clone(), transport),
                ))
                .await?;
        }
        let received =
            tokio::time::timeout(Duration::from_secs(1), subscription.receive_after_head())
                .await??;
        assert_eq!(received.system().sequence(), 100);
        assert_eq!(QueryChangeCodec::query_sequence(&received)?, 2);
        query.stop(&lifecycle_contexts::stop()).await?;
    }
    Ok(())
}

#[tokio::test]
async fn query_replacement_refreshes_identity_and_delivery_without_resetting_transport() {
    let catalog = QueryResultsCatalog::new("delivery").unwrap();
    let id = ComponentId::generate();
    let stream = StreamId::try_new("query/out").unwrap();
    let open = |text: &'static str, capacity| {
        let catalog = catalog.clone();
        let id = id.clone();
        let stream = stream.clone();
        async move {
            let mut config = crate::Query::cypher(
                drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            )
            .query(text)
            .with_outbox_capacity(8)
            .build()
            .unwrap()
            .with_assigned_id(id.clone());
            config.dispatch_buffer_capacity = Some(capacity);
            ContinuousQueryTransformer::new(
                ContinuousQueryDefinition {
                    graph_id: "delivery".into(),
                    id,
                    query: text.into(),
                    language: GraphQueryLanguage::Cypher,
                    output_stream: stream,
                    outbox_capacity: std::num::NonZeroUsize::new(8).unwrap(),
                },
                Arc::new(drasi_core::graph::InMemoryIndexProvider),
            )
            .await
            .unwrap()
            .with_query_configuration(config)
            .unwrap()
            .with_result_catalog(&catalog)
            .unwrap()
        }
    };
    let mut first = open("MATCH (n) RETURN n", 1).await;
    let before = catalog
        .get(&id)
        .unwrap()
        .unwrap()
        .output
        .configuration_hash();
    let sequence = catalog.transport_sequence(&stream).unwrap();
    sequence.store(41, std::sync::atomic::Ordering::Release);
    let mut replacement = open("MATCH (n) RETURN n.name", 8).await;
    assert_eq!(
        catalog
            .transport_sequence(&stream)
            .unwrap()
            .load(std::sync::atomic::Ordering::Acquire),
        41
    );
    assert_ne!(
        catalog
            .get(&id)
            .unwrap()
            .unwrap()
            .output
            .configuration_hash(),
        before
    );
    assert_eq!(catalog.0.state.lock().unwrap().delivery[&id].capacity, 8);
    first.stop(&lifecycle_contexts::stop()).await.unwrap();
    replacement.stop(&lifecycle_contexts::stop()).await.unwrap();
}

#[tokio::test]
async fn outbox_head_lookup_preserves_catalog_head_and_gap_checks() {
    use drasi_core::models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
    };

    let catalog = QueryResultsCatalog::new("outbox-head").unwrap();
    let mut query = ContinuousQueryTransformer::new(
        ContinuousQueryDefinition {
            graph_id: "outbox-head".into(),
            id: crate::test_helpers::component_id(46),
            query: "MATCH (n:Item) RETURN n.value AS value".into(),
            language: GraphQueryLanguage::Cypher,
            output_stream: StreamId::try_new("query/out").unwrap(),
            outbox_capacity: NonZeroUsize::new(1).unwrap(),
        },
        Arc::new(drasi_core::graph::InMemoryIndexProvider),
    )
    .await
    .unwrap()
    .with_result_catalog(&catalog)
    .unwrap();
    query.start(&lifecycle_contexts::start()).await.unwrap();
    for sequence in 1..=2 {
        query
            .transform(InputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("in").unwrap(),
                envelope: GraphChangeCodec::encode_change(
                    SourceChange::Insert {
                        element: Element::Node {
                            metadata: ElementMetadata {
                                reference: ElementReference::new(
                                    "source",
                                    &format!("item-{sequence}"),
                                ),
                                labels: Arc::from([Arc::from("Item")]),
                                effective_from: sequence,
                            },
                            properties: ElementPropertyMap::from(
                                serde_json::json!({"value": sequence}),
                            ),
                        },
                    },
                    StreamId::try_new("source/out").unwrap(),
                    sequence,
                    None,
                )
                .unwrap(),
            })
            .await
            .unwrap();
    }
    let snapshot = catalog
        .snapshot_response(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                .expect("fixture UUID"),
            Duration::from_secs(1),
        )
        .await
        .unwrap();
    let head = catalog
        .outbox_response(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                .expect("fixture UUID"),
            u64::MAX,
            Duration::from_secs(1),
        )
        .await
        .unwrap();
    assert!(head.results.is_empty());
    assert_eq!(head.latest_sequence, 2);
    assert_eq!(head.latest_sequence, snapshot.as_of_sequence);
    assert_eq!(head.output_generation, snapshot.output_generation);
    assert_eq!(head.config_hash, snapshot.config_hash);
    assert!(matches!(
        catalog
            .outbox_response(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                    .expect("fixture UUID"),
                0,
                Duration::from_secs(1)
            )
            .await,
        Err(crate::query_results::FetchError::OutboxGap(_))
    ));
    assert_eq!(
        catalog
            .outbox_response(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                    .expect("fixture UUID"),
                1,
                Duration::from_secs(1)
            )
            .await
            .unwrap()
            .results
            .len(),
        1
    );
    query.stop(&lifecycle_contexts::stop()).await.unwrap();
}

#[tokio::test]
async fn output_generation_reader_survives_retirement_without_defaulting_to_zero() {
    let catalog = QueryResultsCatalog::new("generation-reader").unwrap();
    let id = crate::test_helpers::component_id(46);
    let mut query = ContinuousQueryTransformer::new(
        ContinuousQueryDefinition {
            graph_id: "generation-reader".into(),
            id: id.clone(),
            query: "MATCH (n) RETURN n".into(),
            language: GraphQueryLanguage::Cypher,
            output_stream: StreamId::try_new("query/out").unwrap(),
            outbox_capacity: NonZeroUsize::new(8).unwrap(),
        },
        Arc::new(drasi_core::graph::InMemoryIndexProvider),
    )
    .await
    .unwrap()
    .with_result_catalog(&catalog)
    .unwrap();
    let reader = catalog
        .output_generation_reader(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                .expect("fixture UUID"),
        )
        .unwrap();
    assert_eq!(reader.generation(), 0);
    let owner = query.output_owner();
    owner.state.write().unwrap().generation = 7;
    assert_eq!(reader.generation(), 7);
    query.stop(&lifecycle_contexts::stop()).await.unwrap();
    drop(query);
    assert!(catalog
        .output_generation_reader(
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                .expect("fixture UUID")
        )
        .is_err());
    assert_eq!(reader.generation(), 7);

    let poisoned = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _state = owner.state.write().unwrap();
        panic!("injected metadata lock poisoning");
    }));
    assert!(poisoned.is_err());
    assert_eq!(reader.generation(), 7);
}
