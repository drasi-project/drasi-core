// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#![allow(clippy::print_stdout)]

#[path = "support/mod.rs"]
mod fixture_support;
#[path = "query_support/mod.rs"]
mod query_support;

use anyhow::{ensure, Context, Result};
use async_trait::async_trait;
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use drasi_lib::computation::v1::*;
use std::{
    collections::{BTreeMap, VecDeque},
    num::NonZeroUsize,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

/// Coarse wall-clock bound: stopping must not wait for the 4096 scheduled timers
/// to drain. It leaves headroom for slow CI runners, where an ordinary stop has
/// measured near 3 s; the output-count assertions check starvation directly.
const STOP_GUARD: Duration = Duration::from_secs(5);

fn component_id(name: &str) -> ComponentId {
    let value = match name {
        "timers" => 1,
        "live" => 2,
        "clock" => 3,
        "live-sink" => 4,
        "timers-sink" => 5,
        "timer-input" => 6,
        name if name.starts_with("source-") => {
            name["source-".len()..]
                .parse::<u128>()
                .expect("fixture source index")
                + 100
        }
        name if name.starts_with("sink-") => {
            name["sink-".len()..]
                .parse::<u128>()
                .expect("fixture sink index")
                + 1_000
        }
        other => panic!("missing explicit fixture component ID for {other}"),
    };
    fixture_support::component_id(value)
}

fn descriptor(id: &str, output: bool) -> Result<ComponentDescriptor> {
    Ok(ComponentDescriptor::try_new(
        component_id(id),
        vec![PortDescriptor::new(
            PortId::try_new(if output { "out" } else { "in" })?,
            if output {
                PortDirection::Output
            } else {
                PortDirection::Input
            },
            if output {
                GraphChangeCodec::schema()
            } else {
                QueryChangeCodec::schema()
            }
            .descriptor()
            .clone(),
            PipeRequirements::default(),
        )],
    )?)
}

fn endpoint(id: &str, port: &str) -> Result<Endpoint> {
    Ok(Endpoint::new(component_id(id), PortId::try_new(port)?))
}

fn event(source: &str, key: &str, sequence: u64, timer: bool) -> Result<ChangeEnvelope> {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new(source, key),
            labels: Arc::from([Arc::from("Item")]),
            effective_from: 1000,
        },
        properties: ElementPropertyMap::from(
            serde_json::json!({"producer":source, "value":sequence}),
        ),
    };
    Ok(GraphChangeCodec::encode_change(
        if timer || sequence == 1 {
            SourceChange::Insert { element }
        } else {
            SourceChange::update(element)
        },
        StreamId::try_new(format!("{source}/out"))?,
        sequence,
        None,
    )?)
}

struct ReadySource {
    descriptor: ComponentDescriptor,
    namespace: String,
    produced: Arc<AtomicU64>,
}
#[async_trait]
impl ComputationComponent for ReadySource {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl EnvelopeSource for ReadySource {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        let sequence = self.produced.fetch_add(1, Ordering::Relaxed) + 1;
        Ok(Some(OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope: event(&self.namespace, "live", sequence, false)?,
        }))
    }
}

struct Counter {
    descriptor: ComponentDescriptor,
    count: Arc<AtomicU64>,
    producers: Option<Arc<Mutex<BTreeMap<String, u64>>>>,
}
#[async_trait]
impl ComputationComponent for Counter {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl EnvelopeSink for Counter {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> Result<()> {
        if let Some(producers) = &self.producers {
            let output = QueryChangeCodec::to_legacy_result(&input.envelope)?;
            let mut producers = producers.lock().expect("producer observations");
            for result in output.results {
                let row = match result {
                    drasi_lib::channels::ResultDiff::Add { data, .. }
                    | drasi_lib::channels::ResultDiff::Update { after: data, .. } => data,
                    other => anyhow::bail!("unexpected live result: {other:?}"),
                };
                let producer = row["producer"]
                    .as_str()
                    .context("missing result producer")?;
                *producers.entry(producer.to_owned()).or_default() += 1;
            }
        }
        self.count.fetch_add(1, Ordering::Release);
        Ok(())
    }
}

/// Emits a fixed burst once, then stays open.
struct BurstSource {
    descriptor: ComponentDescriptor,
    events: VecDeque<ChangeEnvelope>,
}
#[async_trait]
impl ComputationComponent for BurstSource {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl EnvelopeSource for BurstSource {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        match self.events.pop_front() {
            Some(envelope) => Ok(Some(OutputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("out")?,
                envelope,
            })),
            None => std::future::pending().await,
        }
    }
}

fn query(id: &str, timer: bool) -> Result<ContinuousQueryDefinition> {
    Ok(ContinuousQueryDefinition {
        graph_id: "responsiveness".into(),
        id: component_id(id),
        query: if timer {
            "MATCH (n:Item) WHERE drasi.trueLater(true, 2000) RETURN n.value AS value"
        } else {
            "MATCH (n:Item) RETURN n.producer AS producer, n.value AS value"
        }
        .into(),
        language: ComputationQueryLanguage::Cypher,
        output_stream: StreamId::try_new(format!("{id}/out"))?,
        outbox_capacity: NonZeroUsize::new(64).expect("nonzero capacity"),
    })
}

async fn responsiveness(runtime: &str) -> Result<()> {
    let mut measurements = Vec::new();
    for _ in 0..8 {
        let scheduling = Arc::new(QuerySchedulingResource::default());
        let live_count = Arc::new(AtomicU64::new(0));
        let timer_count = Arc::new(AtomicU64::new(0));
        let processed = Arc::new(Mutex::new(BTreeMap::<String, u64>::new()));
        let mut builder = plugin_query::add(
            ComputationGraph::builder("responsiveness"),
            ComponentName::try_new("live")?,
            &query("live", false)?,
            plugin_query::Bindings::default(),
        )?;
        // The timer query is driven by its own wakeup path; its 4096 timers are
        // scheduled by a burst on a separate input.
        builder = plugin_query::add(
            builder,
            ComponentName::try_new("timers")?,
            &query("timers", true)?,
            plugin_query::Bindings::default().scheduling(scheduling.clone()),
        )?
        .source(
            ComponentName::try_new("clock")?,
            Box::new(QueryScheduledSource::new(
                component_id("clock"),
                StreamId::try_new("clock/out")?,
                scheduling,
            )?),
        )
        .bind_stream(endpoint("clock", "out")?, StreamId::try_new("clock/out")?)
        .connect(
            EdgeDefinition::new(endpoint("clock", "out")?, endpoint("timers", "in")?),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .source(
            ComponentName::try_new("timer-input")?,
            Box::new(BurstSource {
                descriptor: descriptor("timer-input", true)?,
                events: (1..=4096)
                    .map(|sequence| event("timer-input", &sequence.to_string(), sequence, true))
                    .collect::<Result<_>>()?,
            }),
        )
        .bind_stream(
            endpoint("timer-input", "out")?,
            StreamId::try_new("timer-input/out")?,
        )
        .connect(
            EdgeDefinition::new(endpoint("timer-input", "out")?, endpoint("timers", "in")?),
            Box::new(BoundedPipeConfig { capacity: 64 }),
        );
        let mut producers = Vec::new();
        for index in 0..8 {
            let id = format!("source-{index}");
            let count = Arc::new(AtomicU64::new(0));
            builder = builder
                .source(
                    ComponentName::try_new(id.as_str())?,
                    Box::new(ReadySource {
                        descriptor: descriptor(&id, true)?,
                        namespace: id.clone(),
                        produced: count.clone(),
                    }),
                )
                .bind_stream(
                    endpoint(&id, "out")?,
                    StreamId::try_new(format!("{id}/out"))?,
                )
                .connect(
                    EdgeDefinition::new(endpoint(&id, "out")?, endpoint("live", "in")?),
                    Box::new(BoundedPipeConfig { capacity: 64 }),
                );
            producers.push(count);
        }
        for (id, count) in [("live", live_count.clone()), ("timers", timer_count.clone())] {
            let sink = format!("{id}-sink");
            builder = builder
                .sink(
                    ComponentName::try_new(sink.as_str())?,
                    Box::new(Counter {
                        descriptor: descriptor(&sink, false)?,
                        count,
                        producers: (id == "live").then(|| processed.clone()),
                    }),
                )
                .connect(
                    EdgeDefinition::new(endpoint(id, "out")?, endpoint(&sink, "in")?),
                    Box::new(BoundedPipeConfig { capacity: 64 }),
                );
        }
        let mut graph = builder.build()?;
        let run = graph.start()?;
        let control = run.control();
        let (running, result) = tokio::join!(run, async {
            let result = tokio::time::timeout(Duration::from_secs(5), async {
                while live_count.load(Ordering::Acquire) < 256
                    || timer_count.load(Ordering::Acquire) < 16
                {
                    tokio::task::yield_now().await;
                }
                ensure!(
                    producers
                        .iter()
                        .all(|count| count.load(Ordering::Acquire) > 0),
                    "a ready producer was starved"
                );
                {
                    let processed = processed.lock().expect("producer observations");
                    ensure!(
                        (0..8).all(|index| processed
                            .get(&format!("source-{index}"))
                            .copied()
                            .unwrap_or(0)
                            > 0),
                        "query results starved a producer: {processed:?}"
                    );
                }
                let live = live_count.load(Ordering::Acquire);
                let timers = timer_count.load(Ordering::Acquire);
                ensure!(timers < 4096, "live work waited for timer exhaustion");
                let before = Instant::now();
                let stopped = control
                    .stop_components(GraphRevision(1), GraphSelection::All)
                    .await?;
                let elapsed = before.elapsed();
                ensure!(
                    stopped.summary == OperationSummary::Completed,
                    "stop failed"
                );
                ensure!(
                    elapsed < STOP_GUARD,
                    "stop exceeded responsiveness guard: {elapsed:?}"
                );
                Ok::<_, anyhow::Error>((live, timers, elapsed.as_nanos()))
            })
            .await;
            control.cancel();
            result
        });
        graph.dispose().await?;
        ensure!(
            matches!(running, Ok(()) | Err(GraphError::Cancelled)),
            "graph failed: {running:?}"
        );
        let (live, timers, stop_ns) = result??;
        measurements.push(
            serde_json::json!({"live_outputs":live, "timer_outputs":timers, "stop_ns":stop_ns}),
        );
    }
    println!(
        "{}",
        serde_json::json!({
            "runtime":runtime, "producers":8, "scheduled_per_trial":4096,
            "stop_guard_ns":STOP_GUARD.as_nanos(), "trials":measurements,
        })
    );
    Ok(())
}

#[tokio::test]
async fn ready_queries_and_timer_bursts_remain_responsive_current_thread() -> Result<()> {
    responsiveness("current-thread").await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ready_queries_and_timer_bursts_remain_responsive_multi_thread() -> Result<()> {
    responsiveness("multi-thread").await
}

/// A query run by the query plugin in a graph, with the optional resources
/// the in-process evaluator used to receive directly.
#[allow(dead_code)]
mod plugin_query {
    use std::sync::Arc;

    use drasi_core::computation::{ComputationIndexProvider, InMemoryComputationProvider};
    use drasi_lib::computation::v1::*;

    pub struct Bindings {
        pub provider: Arc<dyn ComputationIndexProvider>,
        pub publication: QueryPublicationMode,
        pub progress: Option<Arc<QuerySourceProgress>>,
        pub bootstrap: Option<Arc<dyn ComputationBootstrapProvider>>,
        pub catalog: Option<QueryResultsCatalog>,
        pub configuration: serde_json::Map<String, serde_json::Value>,
        pub factory: Option<Arc<dyn ComponentFactory>>,
        pub scheduling: Option<Arc<QuerySchedulingResource>>,
    }

    impl Default for Bindings {
        fn default() -> Self {
            Self {
                provider: Arc::new(InMemoryComputationProvider),
                publication: QueryPublicationMode::Atomic,
                progress: None,
                bootstrap: None,
                catalog: None,
                configuration: serde_json::Map::new(),
                factory: None,
                scheduling: None,
            }
        }
    }

    impl Bindings {
        pub fn provider(mut self, provider: Arc<dyn ComputationIndexProvider>) -> Self {
            self.provider = provider;
            self
        }
        pub fn publication(mut self, publication: QueryPublicationMode) -> Self {
            self.publication = publication;
            self
        }
        pub fn progress(mut self, progress: Arc<QuerySourceProgress>) -> Self {
            self.progress = Some(progress);
            self
        }
        pub fn bootstrap(mut self, bootstrap: Arc<dyn ComputationBootstrapProvider>) -> Self {
            self.bootstrap = Some(bootstrap);
            self
        }
        pub fn catalog(mut self, catalog: QueryResultsCatalog) -> Self {
            self.catalog = Some(catalog);
            self
        }
        pub fn scheduling(mut self, scheduling: Arc<QuerySchedulingResource>) -> Self {
            self.scheduling = Some(scheduling);
            self
        }
        /// Use another query plugin's authoring factory.
        pub fn factory(mut self, factory: Arc<dyn ComponentFactory>) -> Self {
            self.factory = Some(factory);
            self
        }
        pub fn set(mut self, key: &str, value: serde_json::Value) -> Self {
            self.configuration.insert(key.to_owned(), value);
            self
        }
    }

    pub fn specification(
        definition: &ContinuousQueryDefinition,
        bindings: &Bindings,
    ) -> anyhow::Result<ComponentSpecification> {
        let mut configuration = serde_json::json!({
            "query": definition.query,
            "stream": definition.output_stream.as_str(),
            "language": match definition.language {
                ComputationQueryLanguage::Cypher => "cypher",
                ComputationQueryLanguage::Gql => "gql",
            },
            "outbox_capacity": definition.outbox_capacity.get(),
            "publication": match bindings.publication {
                QueryPublicationMode::Atomic => "atomic",
                QueryPublicationMode::NonAtomic => "non_atomic",
            },
        });
        for (key, value) in &bindings.configuration {
            configuration[key] = value.clone();
        }
        bindings
            .factory
            .clone()
            .unwrap_or_else(super::query_support::query_factory)
            .specification_from_config(definition.id.clone(), configuration)
    }

    fn resource(kind: &str, definition: &ContinuousQueryDefinition) -> anyhow::Result<ResourceId> {
        Ok(ResourceId::try_new(format!("{kind}/{}", definition.id))?)
    }

    /// Declare `definition` as a plugin query with its bound resources; its
    /// output stream is bound to its `out` port.
    pub fn add(
        mut builder: ComputationGraphBuilder,
        name: ComponentName,
        definition: &ContinuousQueryDefinition,
        bindings: Bindings,
    ) -> anyhow::Result<ComputationGraphBuilder> {
        let mut specification = specification(definition, &bindings)?;
        let factory = bindings
            .factory
            .clone()
            .unwrap_or_else(super::query_support::query_factory);
        let indexes = resource("query-indexes", definition)?;
        let handle =
            QueryIndexProviderResource::handle(ResourceRole::IndexBackend, bindings.provider);
        let capabilities = handle.capabilities();
        builder = builder
            .declare_resource(ResourceSpecification {
                id: indexes.clone(),
                role: ResourceRole::IndexBackend,
                ownership: ResourceOwnership::Borrowed,
                binding: Arc::from(format!("query-indexes:{}", definition.id)),
            })?
            .provide_resource(indexes.clone(), handle)?;
        specification
            .dependencies
            .insert(Arc::from("indexes"), vec![indexes]);
        if let Some(progress) = bindings.progress {
            let id = resource("query-progress", definition)?;
            builder = builder
                .declare_resource(ResourceSpecification {
                    id: id.clone(),
                    role: ResourceRole::Checkpoint,
                    ownership: ResourceOwnership::Borrowed,
                    binding: Arc::from(format!("query-progress:{}", definition.id)),
                })?
                .provide_resource(
                    id.clone(),
                    ResourceHandle::new(
                        ResourceRole::Checkpoint,
                        Arc::new(QuerySourceProgressResource(progress)),
                    )
                    .with_capabilities(capabilities),
                )?;
            specification
                .dependencies
                .insert(Arc::from("source_progress"), vec![id]);
        }
        if let Some(bootstrap) = bindings.bootstrap {
            let id = resource("query-bootstrap", definition)?;
            builder = builder
                .declare_resource(ResourceSpecification {
                    id: id.clone(),
                    role: ResourceRole::Bootstrap,
                    ownership: ResourceOwnership::Graph,
                    binding: Arc::from(format!("query-bootstrap:{}", definition.id)),
                })?
                .provide_resource(
                    id.clone(),
                    ResourceHandle::new(
                        ResourceRole::Bootstrap,
                        Arc::new(QueryBootstrapResource(bootstrap)),
                    ),
                )?;
            specification
                .dependencies
                .insert(Arc::from("bootstrap"), vec![id]);
        }
        if let Some(scheduling) = bindings.scheduling {
            let id = resource("query-scheduling", definition)?;
            builder = builder
                .declare_resource(ResourceSpecification {
                    id: id.clone(),
                    role: ResourceRole::FutureQueue,
                    ownership: ResourceOwnership::Graph,
                    binding: Arc::from(format!("query-scheduling:{}", definition.id)),
                })?
                .provide_resource(id.clone(), scheduling.resource())?;
            specification
                .dependencies
                .insert(Arc::from("scheduling"), vec![id]);
        }
        if let Some(catalog) = bindings.catalog {
            let id = resource("query-catalog", definition)?;
            builder = builder
                .declare_resource(ResourceSpecification {
                    id: id.clone(),
                    role: ResourceRole::QueryCatalog,
                    ownership: ResourceOwnership::Borrowed,
                    binding: Arc::from(format!("query-catalog:{}", definition.id)),
                })?
                .provide_resource(
                    id.clone(),
                    ResourceHandle::new(ResourceRole::QueryCatalog, Arc::new(catalog)),
                )?;
            specification
                .dependencies
                .insert(Arc::from("catalog"), vec![id]);
        }
        let output = Endpoint::new(definition.id.clone(), PortId::try_new("out")?);
        Ok(builder
            .component(name, specification, factory)
            .bind_stream(output, definition.output_stream.clone()))
    }

    /// The rows of `query`'s current result snapshot, as JSON.
    pub async fn rows(
        catalog: &QueryResultsCatalog,
        query: &ComponentId,
    ) -> anyhow::Result<Vec<serde_json::Value>> {
        let snapshot = catalog
            .snapshot(query, std::time::Duration::from_secs(5))
            .await?;
        Ok(
            QueryChangeCodec::legacy_snapshot_rows(&snapshot.projector, snapshot.rows)?
                .map(|(_, row)| row)
                .collect(),
        )
    }
}
