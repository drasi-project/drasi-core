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

#![cfg(test)]

#[path = "support/mod.rs"]
mod fixture_support;
#[cfg(feature = "computation-rocksdb-tests")]
#[path = "query_support/mod.rs"]
mod query_support;
use fixture_support::FixtureGraphBuilderExt as _;

use async_trait::async_trait;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_lib::{
    computation::v1::*,
    wal::{WalError, WalProvider, WriteAheadLogConfig},
};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

#[derive(Default)]
struct Wal {
    rows: Mutex<BTreeMap<u64, SourceChange>>,
    deletes: AtomicUsize,
    prunes: AtomicUsize,
}

#[async_trait]
impl WalProvider for Wal {
    async fn register(
        &self,
        _scope: &drasi_core_types::StorageScope,
        _: &drasi_core_types::ComponentId,
        _: WriteAheadLogConfig,
    ) -> std::result::Result<(), WalError> {
        Ok(())
    }
    async fn append(
        &self,
        _scope: &drasi_core_types::StorageScope,
        _: &drasi_core_types::ComponentId,
        event: &SourceChange,
    ) -> std::result::Result<u64, WalError> {
        let mut rows = self.rows.lock().expect("rows");
        let sequence = rows.keys().next_back().copied().unwrap_or(0) + 1;
        rows.insert(sequence, event.clone());
        Ok(sequence)
    }
    async fn read_from(
        &self,
        _scope: &drasi_core_types::StorageScope,
        source: &drasi_core_types::ComponentId,
        sequence: u64,
    ) -> std::result::Result<Vec<(u64, SourceChange)>, WalError> {
        let rows = self.rows.lock().expect("rows");
        if rows.keys().next().is_some_and(|oldest| sequence < *oldest) {
            return Err(WalError::PositionUnavailable {
                source_id: source.clone(),
                requested: sequence,
                oldest_available: rows.keys().next().copied(),
            });
        }
        Ok(rows
            .range(sequence..)
            .map(|(sequence, change)| (*sequence, change.clone()))
            .collect())
    }
    async fn prune_up_to(
        &self,
        _scope: &drasi_core_types::StorageScope,
        _: &drasi_core_types::ComponentId,
        sequence: u64,
    ) -> std::result::Result<u64, WalError> {
        self.prunes.fetch_add(1, Ordering::SeqCst);
        let mut rows = self.rows.lock().expect("rows");
        let before = rows.len();
        rows.retain(|seq, _| *seq > sequence);
        Ok((before - rows.len()) as u64)
    }
    async fn head_sequence(
        &self,
        _scope: &drasi_core_types::StorageScope,
        _: &drasi_core_types::ComponentId,
    ) -> std::result::Result<u64, WalError> {
        Ok(self
            .rows
            .lock()
            .expect("rows")
            .keys()
            .next_back()
            .copied()
            .unwrap_or(0))
    }
    async fn oldest_sequence(
        &self,
        _scope: &drasi_core_types::StorageScope,
        _: &drasi_core_types::ComponentId,
    ) -> std::result::Result<Option<u64>, WalError> {
        Ok(self.rows.lock().expect("rows").keys().next().copied())
    }
    async fn event_count(
        &self,
        _scope: &drasi_core_types::StorageScope,
        _: &drasi_core_types::ComponentId,
    ) -> std::result::Result<u64, WalError> {
        Ok(self.rows.lock().expect("rows").len() as u64)
    }
    async fn delete_wal(
        &self,
        _scope: &drasi_core_types::StorageScope,
        _: &drasi_core_types::ComponentId,
    ) -> std::result::Result<(), WalError> {
        self.deletes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn event(id: u64) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("source", &id.to_string()),
                labels: Arc::from([Arc::from("Item")]),
                effective_from: id,
            },
            properties: ElementPropertyMap::new(),
        },
    }
}

#[tokio::test]
async fn wal_source_resumes_in_order_then_observes_live_appends_without_owning_partition_cleanup() {
    let wal = Arc::new(Wal::default());
    for index in 1..=3 {
        wal.append(
            &drasi_core_types::StorageScope::default(),
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                .expect("fixture UUID"),
            &event(index),
        )
        .await
        .expect("append");
    }
    let resource = Arc::new(WalSourceResource {
        provider: wal.clone(),
        scope: drasi_lib::StorageScope::default(),
        source_id: fixture_support::component_id(77),
    });
    let mut source = WalReplaySource::new(
        fixture_support::component_id(719),
        StreamId::try_new("replay/out").expect("stream"),
        resource,
        1,
    );
    source
        .start(&lifecycle_contexts::start())
        .await
        .expect("resume after one");
    for sequence in [2, 3] {
        let output = source.next().await.expect("replay").expect("event");
        assert_eq!(
            GraphChangeCodec::source_metadata(&output.envelope)
                .expect("metadata")
                .expect("source")
                .sequence,
            Some(sequence)
        );
        assert_eq!(
            output.envelope.system().sequence(),
            sequence - 1,
            "adapter sequence is separate"
        );
    }
    wal.append(
        &drasi_core_types::StorageScope::default(),
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
            .expect("fixture UUID"),
        &event(4),
    )
    .await
    .expect("live append");
    let live = source.next().await.expect("live").expect("event");
    assert_eq!(
        GraphChangeCodec::source_metadata(&live.envelope)
            .expect("metadata")
            .expect("source")
            .sequence,
        Some(4)
    );
    source
        .stop(&lifecycle_contexts::stop())
        .await
        .expect("stop only adapter");
    assert_eq!(wal.deletes.load(Ordering::SeqCst), 0);
    source
        .start(&lifecycle_contexts::start())
        .await
        .expect("explicit replay restart");
    let replayed = source.next().await.expect("replay").expect("event");
    assert!(replayed.envelope.system().sequence() > live.envelope.system().sequence());
    assert_eq!(
        GraphChangeCodec::source_metadata(&replayed.envelope)
            .expect("metadata")
            .expect("source")
            .sequence,
        Some(2)
    );
    source
        .stop(&lifecycle_contexts::stop())
        .await
        .expect("stop");
}

#[tokio::test]
async fn unavailable_wal_position_is_reported_instead_of_silently_skipped() {
    let wal = Arc::new(Wal::default());
    for index in 1..=3 {
        wal.append(
            &drasi_core_types::StorageScope::default(),
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
                .expect("fixture UUID"),
            &event(index),
        )
        .await
        .expect("append");
    }
    wal.prune_up_to(
        &drasi_core_types::StorageScope::default(),
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000004d")
            .expect("fixture UUID"),
        2,
    )
    .await
    .expect("prune");
    let mut source = WalReplaySource::new(
        fixture_support::component_id(719),
        StreamId::try_new("replay/out").expect("stream"),
        Arc::new(WalSourceResource {
            provider: wal,
            scope: drasi_lib::StorageScope::default(),
            source_id: fixture_support::component_id(77),
        }),
        0,
    );
    assert!(source
        .start(&lifecycle_contexts::start())
        .await
        .expect_err("strict replay")
        .downcast_ref::<WalError>()
        .is_some());
}

#[cfg(feature = "computation-rocksdb-tests")]
mod persistent_progress {
    use super::*;
    use drasi_core::computation::ComputationIndexProvider;
    use drasi_index_rocksdb::{
        computation::RocksDbComputationProvider, RocksDbMemoryBudget, RocksIndexOptions,
    };
    use std::{num::NonZeroUsize, time::Duration};
    use tokio::sync::mpsc;

    struct Sink {
        descriptor: ComponentDescriptor,
        received: mpsc::Sender<ChangeEnvelope>,
    }
    #[async_trait]
    impl ComputationComponent for Sink {
        fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
            drasi_lib::computation::v1::ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.descriptor
        }
        drasi_lib::passive_component_lifecycle!();
    }
    #[async_trait]
    impl EnvelopeSink for Sink {
        fn completion(&self) -> SinkCompletion {
            SinkCompletion::Handled
        }
        async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
            self.received.send(input.envelope).await?;
            Ok(())
        }
    }

    fn query_definition() -> ContinuousQueryDefinition {
        ContinuousQueryDefinition {
            graph_id: "source-progress".into(),
            id: fixture_support::component_id(46),
            query: "MATCH (n:Item) RETURN n AS item".into(),
            language: ComputationQueryLanguage::Cypher,
            output_stream: StreamId::try_new("query/out").expect("stream"),
            outbox_capacity: NonZeroUsize::new(8).expect("capacity"),
        }
    }

    /// Stand-in for the retired in-process query evaluator the fan-out resume
    /// test drove directly, one input at a time per owner. It is never
    /// reached: that test replays a legacy Source's WAL and stays ignored
    /// until that replay is removed.
    struct RetiredQuery;

    struct RetiredResults;

    struct RetiredSnapshot {
        rows: Vec<()>,
    }

    impl RetiredResults {
        fn snapshot(&self) -> anyhow::Result<RetiredSnapshot> {
            unimplemented!("the linked query runtime is retired")
        }
    }

    impl RetiredQuery {
        fn new(
            _: ContinuousQueryDefinition,
            _: Arc<dyn ComputationIndexProvider>,
            _: Arc<QuerySourceProgress>,
        ) -> Self {
            unimplemented!("the linked query runtime is retired")
        }

        async fn transform(&mut self, _: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
            unimplemented!("the linked query runtime is retired")
        }

        fn results(&self) -> RetiredResults {
            unimplemented!("the linked query runtime is retired")
        }

        async fn stop(&mut self, _: &StopContext) -> anyhow::Result<()> {
            unimplemented!("the linked query runtime is retired")
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn wal_factory_binds_the_concrete_consumer_set_to_two_actual_query_owners(
    ) -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let indexes: Arc<dyn ComputationIndexProvider> = Arc::new(RocksDbComputationProvider::new(
            directory.path(),
            RocksIndexOptions::new(
                false,
                false,
                RocksDbMemoryBudget::from_total_budget_bytes(32 << 20)?,
            ),
        ));
        let wal = Arc::new(Wal::default());
        for sequence in 1..=2 {
            wal.append(
                &drasi_core_types::StorageScope::default(),
                &fixture_support::component_id(77),
                &event(sequence),
            )
            .await?;
        }
        let source_id = fixture_support::component_id(77);
        let endpoint = |id: &ComponentId, port: &str| {
            Endpoint::new(id.clone(), PortId::try_new(port).expect("port"))
        };
        let (sent, mut received) = mpsc::channel(8);
        let mut builder = ComputationGraph::builder("source-progress");
        let mut owners = Vec::new();
        let mut results = Vec::new();
        let query_ids = [fixture_support::component_id(201), fixture_support::component_id(202)];
        for ((name, query_id), sink_id) in ["left", "right"]
            .into_iter()
            .zip(query_ids.iter())
            .zip([fixture_support::component_id(203), fixture_support::component_id(204)])
        {
            let mut definition = query_definition();
            definition.id = query_id.clone();
            definition.output_stream = StreamId::try_new(format!("{name}/out"))?;
            let owner = Arc::new(QuerySourceProgress::new(
                "source-progress",
                definition.id.clone(),
            )?);
            let catalog = QueryResultsCatalog::new("source-progress")?;
            results.push((catalog.clone(), query_id.clone()));
            let mut query =
                query_support::query_specification(&definition, QueryPublicationMode::Atomic)?;
            for (dependency, role, handle) in [
                (
                    "indexes",
                    ResourceRole::IndexBackend,
                    QueryIndexProviderResource::handle(ResourceRole::IndexBackend, indexes.clone()),
                ),
                (
                    "source_progress",
                    ResourceRole::Checkpoint,
                    ResourceHandle::new(
                        ResourceRole::Checkpoint,
                        Arc::new(QuerySourceProgressResource(owner.clone())),
                    ),
                ),
                (
                    "catalog",
                    ResourceRole::QueryCatalog,
                    ResourceHandle::new(ResourceRole::QueryCatalog, Arc::new(catalog)),
                ),
            ] {
                let resource = ResourceId::try_new(format!("{dependency}-{name}"))?;
                query
                    .dependencies
                    .insert(Arc::from(dependency), vec![resource.clone()]);
                builder = builder
                    .declare_resource(ResourceSpecification {
                        id: resource.clone(),
                        role,
                        ownership: ResourceOwnership::Borrowed,
                        binding: Arc::from(format!("{dependency}:{name}")),
                    })?
                    .provide_resource(resource, handle)?;
            }
            owners.push(owner);
            builder = builder
                .fixture_component(query, query_support::query_factory())
                .fixture_sink(Box::new(Sink {
                    descriptor: ComponentDescriptor::try_new(
                        sink_id.clone(),
                        vec![PortDescriptor::new(
                            PortId::try_new("in")?,
                            PortDirection::Input,
                            QueryChangeCodec::schema().descriptor().clone(),
                            PipeRequirements::default(),
                        )],
                    )?,
                    received: sent.clone(),
                }))
                .bind_stream(
                    endpoint(query_id, "out"),
                    StreamId::try_new(format!("{name}/out"))?,
                )
                .connect(
                    EdgeDefinition::new(endpoint(&source_id, "out"), endpoint(query_id, "in")),
                    Box::new(BoundedPipeConfig { capacity: 1 }),
                )
                .connect(
                    EdgeDefinition::new(endpoint(query_id, "out"), endpoint(&sink_id, "in")),
                    Box::new(BoundedPipeConfig { capacity: 1 }),
                );
        }
        let consumers = Arc::new(ConsumerProgressSet::new(
            "source-progress",
            fixture_support::component_id(77),
            owners.clone(),
        )?);
        let factory = Arc::new(WalReplaySourceFactory::default());
        let specification = ComponentSpecification {
            descriptor: WalReplaySource::new(
                fixture_support::component_id(77),
                StreamId::try_new("source/out")?,
                Arc::new(WalSourceResource {
                    provider: wal.clone(),
                    scope: drasi_lib::StorageScope::default(),
                    source_id: source_id.clone(),
                }),
                0,
            )
            .descriptor()
            .clone(),
            role: ComponentRole::Source,
            completion: None,
            implementation: factory.descriptor().implementation.clone(),
            configuration_version: 1,
            configuration: BTreeMap::from([(
                Arc::from("stream"),
                ConfigurationValue::Literal("source/out".into()),
            )]),
            dependencies: BTreeMap::from([
                (Arc::from("wal"), vec![ResourceId::try_new("wal")?]),
                (
                    Arc::from("consumer_progress"),
                    vec![ResourceId::try_new("consumers")?],
                ),
            ]),
        };
        let mut conflicting = specification.clone();
        conflicting.dependencies.insert(
            Arc::from("source_progress"),
            vec![ResourceId::try_new("single")?],
        );
        assert!(factory.validate(&conflicting).is_err());
        for (name, role, handle) in [
            (
                "wal",
                ResourceRole::Wal,
                ResourceHandle::new(
                    ResourceRole::Wal,
                    Arc::new(WalSourceResource {
                        provider: wal.clone(),
                        scope: drasi_lib::StorageScope::default(),
                        source_id: source_id.clone(),
                    }),
                ),
            ),
            (
                "consumers",
                ResourceRole::Checkpoint,
                ResourceHandle::new(ResourceRole::Checkpoint, consumers),
            ),
        ] {
            let id = ResourceId::try_new(name)?;
            builder = builder
                .declare_resource(ResourceSpecification {
                    id: id.clone(),
                    role,
                    ownership: ResourceOwnership::Borrowed,
                    binding: Arc::from(name),
                })?
                .provide_resource(id, handle)?;
        }
        let mut graph = builder
            .component(fixture_support::component_name(), specification, factory)
            .bind_stream(
                endpoint(&source_id, "out"),
                StreamId::try_new("source/out")?,
            )
            .build()?;
        assert!(owners.iter().all(|owner| !owner.snapshot().ready));
        let run = graph.start()?;
        let control = run.control();
        let (execution, observed) = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::join!(run, async {
                let collected = async {
                    let mut by_query: BTreeMap<ComponentId, Vec<u64>> = BTreeMap::new();
                    for _ in 0..4 {
                        let output = received
                            .recv()
                            .await
                            .ok_or_else(|| anyhow::anyhow!("query output closed"))?;
                        by_query
                            .entry(QueryChangeCodec::metadata(&output)?.query_id)
                            .or_default()
                            .push(QueryChangeCodec::query_sequence(&output)?);
                    }
                    anyhow::ensure!(
                        by_query
                            == BTreeMap::from([
                                (query_ids[0].clone(), vec![1, 2]),
                                (query_ids[1].clone(), vec![1, 2]),
                            ]),
                        "WAL fan-out differed: {by_query:?}"
                    );
                    for (catalog, query_id) in &results {
                        anyhow::ensure!(
                            catalog
                                .snapshot(query_id, Duration::from_secs(5))
                                .await?
                                .rows
                                .len()
                                == 2,
                            "query {query_id} rows"
                        );
                    }
                    Ok::<_, anyhow::Error>(())
                }
                .await;
                control.cancel();
                collected
            })
        })
        .await?;
        observed?;
        assert!(matches!(execution, Err(GraphError::Cancelled)));
        for owner in &owners {
            assert_eq!(
                owner.snapshot().checkpoints[&SourceProgressKey::Source(source_id.clone())]
                    .sequence,
                2
            );
        }
        assert_eq!(wal.deletes.load(Ordering::SeqCst), 0);
        assert_eq!(wal.prunes.load(Ordering::SeqCst), 0);
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn wal_fanout_resumes_from_the_slowest_actual_owner_without_repeating_fast_owner_effects()
    {
        let directory = tempfile::tempdir().expect("indexes");
        let indexes: Arc<dyn ComputationIndexProvider> = Arc::new(RocksDbComputationProvider::new(
            directory.path(),
            RocksIndexOptions::new(
                false,
                false,
                RocksDbMemoryBudget::from_total_budget_bytes(32 << 20).expect("budget"),
            ),
        ));
        let wal = Arc::new(Wal::default());
        for sequence in 1..=3 {
            wal.append(
                &drasi_core_types::StorageScope::default(),
                &fixture_support::component_id(77),
                &event(sequence),
            )
            .await
            .expect("append");
        }
        let resource = Arc::new(WalSourceResource {
            provider: wal.clone(),
            scope: drasi_lib::StorageScope::default(),
            source_id: fixture_support::component_id(77),
        });
        let source_id = fixture_support::component_id(77);
        let output_stream = StreamId::try_new("source/out").expect("stream");
        let mut queries = Vec::new();
        let mut owners = Vec::new();
        for (name, query_id) in [
            ("left", fixture_support::component_id(201)),
            ("right", fixture_support::component_id(202)),
        ] {
            let mut definition = query_definition();
            definition.id = query_id;
            definition.output_stream = StreamId::try_new(format!("{name}/out")).expect("output");
            let owner = Arc::new(
                QuerySourceProgress::new("source-progress", definition.id.clone()).expect("owner"),
            );
            let query = RetiredQuery::new(definition, indexes.clone(), owner.clone());
            queries.push(query);
            owners.push(owner);
        }
        let mut seed = WalReplaySource::new(
            source_id.clone(),
            output_stream.clone(),
            resource.clone(),
            0,
        );
        seed.start(&lifecycle_contexts::start())
            .await
            .expect("seed source");
        let first = seed.next().await.expect("first").expect("event");
        let second = seed.next().await.expect("second").expect("event");
        for query in &mut queries {
            query
                .transform(InputEnvelope {
                    execution_context: Default::default(),
                    port: PortId::try_new("in").expect("port"),
                    envelope: first.envelope.clone(),
                })
                .await
                .expect("first handled");
        }
        queries[0]
            .transform(InputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("in").expect("port"),
                envelope: second.envelope,
            })
            .await
            .expect("fast consumer handles second");
        seed.stop(&lifecycle_contexts::stop())
            .await
            .expect("stop seed");
        let consumers = Arc::new(
            ConsumerProgressSet::new("source-progress", source_id.clone(), owners.clone())
                .expect("actual consumers"),
        );
        let mut invalid = WalReplaySource::new(
            source_id.clone(),
            output_stream.clone(),
            resource.clone(),
            2,
        )
        .with_consumer_progress(consumers.clone())
        .expect("binding");
        assert!(
            invalid.start(&lifecycle_contexts::start()).await.is_err(),
            "configured resume must not skip the slow owner"
        );
        invalid
            .stop(&lifecycle_contexts::stop())
            .await
            .expect("cleanup rejected start");
        let mut source =
            WalReplaySource::new(source_id.clone(), output_stream.clone(), resource, 0)
                .with_consumer_progress(consumers)
                .expect("multi-owner binding");
        source
            .start(&lifecycle_contexts::start())
            .await
            .expect("resume all owners");
        let replay = source.next().await.expect("replay").expect("second event");
        assert_eq!(
            GraphChangeCodec::source_metadata(&replay.envelope)
                .expect("metadata")
                .expect("source")
                .sequence,
            Some(2),
        );
        assert_eq!(replay.envelope.system().sequence(), 3);
        let input = InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in").expect("port"),
            envelope: replay.envelope,
        };
        assert!(queries[0]
            .transform(input.clone())
            .await
            .expect("fast duplicate")
            .is_empty());
        assert!(!queries[1]
            .transform(input)
            .await
            .expect("slow catch-up")
            .is_empty());
        let third = source.next().await.expect("next").expect("third event");
        assert_eq!(third.envelope.system().sequence(), 4);
        for query in &mut queries {
            assert!(!query
                .transform(InputEnvelope {
                    execution_context: Default::default(),
                    port: PortId::try_new("in").expect("port"),
                    envelope: third.envelope.clone(),
                })
                .await
                .expect("third handled")
                .is_empty());
            assert_eq!(query.results().snapshot().expect("snapshot").rows.len(), 3);
        }
        for owner in &owners {
            assert_eq!(
                owner.snapshot().checkpoints[&SourceProgressKey::Source(source_id.clone())]
                    .sequence,
                3,
            );
            assert_eq!(owner.snapshot().transport_sequences[&output_stream], 4);
        }
        source
            .stop(&lifecycle_contexts::stop())
            .await
            .expect("stop source");
        for query in &mut queries {
            query
                .stop(&lifecycle_contexts::stop())
                .await
                .expect("stop query");
        }
        assert_eq!(wal.deletes.load(Ordering::SeqCst), 0);
        assert_eq!(wal.prunes.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn wal_resume_waits_for_and_uses_real_committed_query_progress_across_reconstruction() {
        let temp = tempfile::tempdir().expect("temp");
        let indexes: Arc<dyn ComputationIndexProvider> = Arc::new(RocksDbComputationProvider::new(
            temp.path(),
            RocksIndexOptions::new(
                false,
                false,
                RocksDbMemoryBudget::from_total_budget_bytes(32 << 20).expect("budget"),
            ),
        ));
        let progress = Arc::new(
            QuerySourceProgress::new("source-progress", fixture_support::component_id(46))
                .expect("scope"),
        );
        let wal = Arc::new(Wal::default());
        wal.append(
            &drasi_core_types::StorageScope::default(),
            &fixture_support::component_id(77),
            &event(1),
        )
        .await
        .expect("first");
        let wal_resource = Arc::new(WalSourceResource {
            provider: wal.clone(),
            scope: drasi_lib::StorageScope::default(),
            source_id: fixture_support::component_id(77),
        });
        let source_factory = Arc::new(WalReplaySourceFactory::default());
        let query_factory = query_support::query_factory();
        let source_id = fixture_support::component_id(77);
        let query_id = fixture_support::component_id(46);
        let sink_id = fixture_support::component_id(101);
        let endpoint = |id: &ComponentId, port: &str| {
            Endpoint::new(id.clone(), PortId::try_new(port).expect("port"))
        };
        let resource_id = |id: &str| ResourceId::try_new(id).expect("resource");
        let literal = |value: &str| ConfigurationValue::Literal(value.into());
        let (received, mut output) = mpsc::channel(8);
        let source = ComponentSpecification {
            descriptor: ComponentDescriptor::try_new(
                fixture_support::component_id(77),
                vec![PortDescriptor::new(
                    PortId::try_new("out").expect("port"),
                    PortDirection::Output,
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )
            .expect("source"),
            role: ComponentRole::Source,
            completion: None,
            implementation: source_factory.descriptor().implementation.clone(),
            configuration_version: 1,
            configuration: BTreeMap::from([(Arc::from("stream"), literal("source/out"))]),
            dependencies: BTreeMap::from([
                (Arc::from("wal"), vec![resource_id("wal")]),
                (Arc::from("source_progress"), vec![resource_id("progress")]),
            ]),
        };
        let mut query =
            query_support::query_specification(&query_definition(), QueryPublicationMode::Atomic)
                .expect("query specification");
        query.dependencies.extend([
            (Arc::from("indexes"), vec![resource_id("indexes")]),
            (Arc::from("source_progress"), vec![resource_id("progress")]),
        ]);
        // The source, query and sink over the shared WAL, indexes and progress;
        // each call reconstructs every component.
        let graph = |received: mpsc::Sender<ChangeEnvelope>| {
            let sink = Sink {
                descriptor: ComponentDescriptor::try_new(
                    fixture_support::component_id(101),
                    vec![PortDescriptor::new(
                        PortId::try_new("in").expect("port"),
                        PortDirection::Input,
                        QueryChangeCodec::schema().descriptor().clone(),
                        PipeRequirements::default(),
                    )],
                )
                .expect("sink"),
                received: received.clone(),
            };
            let mut builder = ComputationGraph::builder("source-progress")
                .component(
                    fixture_support::component_name(),
                    source.clone(),
                    source_factory.clone(),
                )
                .component(
                    fixture_support::component_name(),
                    query.clone(),
                    query_factory.clone(),
                )
                .fixture_sink(Box::new(sink))
                .bind_stream(
                    endpoint(&source_id, "out"),
                    StreamId::try_new("source/out").expect("stream"),
                )
                .bind_stream(
                    endpoint(&query_id, "out"),
                    StreamId::try_new("query/out").expect("stream"),
                )
                .connect(
                    EdgeDefinition::new(endpoint(&source_id, "out"), endpoint(&query_id, "in")),
                    Box::new(BoundedPipeConfig { capacity: 1 }),
                )
                .connect(
                    EdgeDefinition::new(endpoint(&query_id, "out"), endpoint(&sink_id, "in")),
                    Box::new(BoundedPipeConfig { capacity: 1 }),
                );
            for (id, role, handle) in [
                (
                    "wal",
                    ResourceRole::Wal,
                    ResourceHandle::new(ResourceRole::Wal, wal_resource.clone()),
                ),
                (
                    "indexes",
                    ResourceRole::IndexBackend,
                    drasi_lib::computation::v1::QueryIndexProviderResource::handle(
                        ResourceRole::IndexBackend,
                        indexes.clone(),
                    ),
                ),
                (
                    "progress",
                    ResourceRole::Checkpoint,
                    ResourceHandle::new(
                        ResourceRole::Checkpoint,
                        Arc::new(QuerySourceProgressResource(progress.clone())),
                    ),
                ),
            ] {
                builder = builder
                    .declare_resource(ResourceSpecification {
                        id: resource_id(id),
                        role,
                        ownership: ResourceOwnership::Borrowed,
                        binding: Arc::from(id),
                    })
                    .expect("declare")
                    .provide_resource(resource_id(id), handle)
                    .expect("provide");
            }
            builder.build().expect("preflight")
        };
        let mut graph_run = graph(received);

        assert!(
            !progress.snapshot().ready,
            "construction is not activation or acknowledgement"
        );
        let run = graph_run.start().expect("scope");
        let control = run.control();
        let (result, ()) = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::join!(run, async {
                let startup = control.startup_report().await.expect("startup");
                assert_eq!(startup.summary, OperationSummary::Completed, "{startup:?}");
                assert_eq!(
                    output
                        .recv()
                        .await
                        .expect("first output")
                        .system()
                        .sequence(),
                    1
                );
                let key = SourceProgressKey::Source(source_id.clone());
                assert_eq!(progress.snapshot().checkpoints[&key].sequence, 1);
                assert_eq!(
                    progress.snapshot().checkpoints[&key]
                        .source_position
                        .as_deref(),
                    Some(&1u64.to_be_bytes()[..])
                );
                wal.append(
                    &drasi_core_types::StorageScope::default(),
                    &source_id,
                    &event(2),
                )
                .await
                .expect("live append");
                assert_eq!(
                    output
                        .recv()
                        .await
                        .expect("live output")
                        .system()
                        .sequence(),
                    2
                );
                assert_eq!(progress.snapshot().checkpoints[&key].sequence, 2);
                control.cancel();
            })
        })
        .await
        .expect("progress handoff deadlocked");
        assert!(matches!(result, Err(GraphError::Cancelled)));
        graph_run.shutdown().await.expect("shutdown");
        drop(graph_run);
        assert!(!progress.snapshot().ready);

        // A reconstructed source and query resume from the query's committed
        // progress.
        let (received, mut output) = mpsc::channel(8);
        let mut graph_run = graph(received);
        let run = graph_run.start().expect("scope");
        let control = run.control();
        let (result, ()) = tokio::time::timeout(Duration::from_secs(15), async {
            tokio::join!(run, async {
                let startup = control.startup_report().await.expect("startup");
                assert_eq!(startup.summary, OperationSummary::Completed, "{startup:?}");
                wal.append(
                    &drasi_core_types::StorageScope::default(),
                    &source_id,
                    &event(3),
                )
                .await
                .expect("next append");
                assert_eq!(
                    output
                        .recv()
                        .await
                        .expect("resumed output")
                        .system()
                        .sequence(),
                    3
                );
                let key = SourceProgressKey::Source(source_id.clone());
                // The query commits its progress once the output is handled.
                while progress.snapshot().checkpoints[&key].sequence < 3 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                let snapshot = progress.snapshot();
                assert_eq!(snapshot.checkpoints[&key].sequence, 3);
                assert_eq!(
                    snapshot.checkpoints[&key].source_position.as_deref(),
                    Some(&3u64.to_be_bytes()[..])
                );
                assert_eq!(
                    snapshot.transport_sequences[&StreamId::try_new("source/out").expect("stream")],
                    3,
                    "new adapter continues the committed transport sequence instead of reusing it"
                );
                control.cancel();
            })
        })
        .await
        .expect("resumed progress deadlocked");
        assert!(matches!(result, Err(GraphError::Cancelled)));
        graph_run.shutdown().await.expect("shutdown");
        assert_eq!(wal.deletes.load(Ordering::SeqCst), 0);
    }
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
