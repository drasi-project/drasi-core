// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#[path = "support/mod.rs"]
mod fixture_support;
#[path = "query_support/mod.rs"]
mod query_support;

use std::{
    collections::VecDeque,
    io::Write,
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::Instant,
};

use async_trait::async_trait;

use drasi_core::{
    computation::{ComputationIndexProvider, InMemoryComputationProvider},
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_lib::computation::v1::*;
use serde_json::{json, Value};

const TEXT: &str = "MATCH (w:Workload) OPTIONAL MATCH (p:Plan) OPTIONAL MATCH (r:Readiness)
WITH w, r.ready = true AND p.version > 0 AS confirmed
RETURN w.id AS id, sum(CASE WHEN confirmed THEN w.replicas ELSE 0 END) AS ready";

struct Feed {
    descriptor: ComponentDescriptor,
    events: VecDeque<ChangeEnvelope>,
}
#[async_trait]
impl ComputationComponent for Feed {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl EnvelopeSource for Feed {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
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

struct Collect {
    descriptor: ComponentDescriptor,
    events: Arc<Mutex<Vec<ChangeEnvelope>>>,
}
#[async_trait]
impl ComputationComponent for Collect {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl EnvelopeSink for Collect {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        self.events.lock().expect("results").push(input.envelope);
        Ok(())
    }
}

fn descriptor(
    id: ComponentId,
    port: &str,
    direction: PortDirection,
    schema: &Schema,
) -> ComponentDescriptor {
    ComponentDescriptor::try_new(
        id,
        vec![PortDescriptor::new(
            PortId::try_new(port).expect("port"),
            direction,
            schema.descriptor().clone(),
            PipeRequirements::default(),
        )],
    )
    .expect("descriptor")
}

fn change(
    sequence: u64,
    id: &str,
    label: &str,
    properties: Value,
    update: bool,
) -> anyhow::Result<ChangeEnvelope> {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("source", id),
            labels: Arc::from([Arc::from(label)]),
            effective_from: 1000 + sequence,
        },
        properties: ElementPropertyMap::from(properties),
    };
    let change = if update {
        SourceChange::update(element)
    } else {
        SourceChange::Insert { element }
    };
    Ok(GraphChangeCodec::encode_change(
        change,
        StreamId::try_new("source/out")?,
        sequence,
        None,
    )?)
}

async fn measure(
    id: ComponentId,
    name: &str,
    provider: Arc<dyn ComputationIndexProvider>,
) -> anyhow::Result<Value> {
    assert!(
        provider.is_volatile(),
        "the demo's query-state comparison must be in memory"
    );
    let mut events = VecDeque::new();
    let mut sequence = 0;
    for number in 0..12 {
        sequence += 1;
        events.push_back(change(
            sequence,
            &format!("workload-{number}"),
            "Workload",
            json!({"id":number,"replicas":2}),
            false,
        )?);
    }
    sequence += 1;
    events.push_back(change(
        sequence,
        "plan",
        "Plan",
        json!({"version":1}),
        false,
    )?);
    sequence += 1;
    events.push_back(change(
        sequence,
        "ready",
        "Readiness",
        json!({"ready":false}),
        false,
    )?);
    for iteration in 0..40 {
        sequence += 1;
        events.push_back(change(
            sequence,
            "ready",
            "Readiness",
            json!({"ready":iteration % 2 == 0}),
            true,
        )?);
    }
    let last = sequence;
    let source = fixture_support::component_id(2);
    let sink = fixture_support::component_id(3);
    let owner = Arc::new(QuerySourceProgress::new(
        "memory-provider-isolation",
        id.clone(),
    )?);
    let catalog = QueryResultsCatalog::new("memory-provider-isolation")?;
    let results = Arc::new(Mutex::new(Vec::new()));
    let source_out = Endpoint::new(source.clone(), PortId::try_new("out")?);
    let builder = plugin_query::add(
        ComputationGraph::builder("memory-provider-isolation")
            .source(
                ComponentName::try_new("source")?,
                Box::new(Feed {
                    descriptor: descriptor(
                        source,
                        "out",
                        PortDirection::Output,
                        &GraphChangeCodec::schema(),
                    ),
                    events,
                }),
            )
            .bind_stream(source_out.clone(), StreamId::try_new("source/out")?),
        ComponentName::try_new(name)?,
        &ContinuousQueryDefinition {
            graph_id: "memory-provider-isolation".into(),
            id: id.clone(),
            query: TEXT.into(),
            language: ComputationQueryLanguage::Cypher,
            output_stream: StreamId::try_new(format!("{name}/out"))?,
            outbox_capacity: NonZeroUsize::new(8).expect("capacity"),
        },
        plugin_query::Bindings::default()
            .provider(provider)
            .publication(QueryPublicationMode::NonAtomic)
            .progress(owner.clone())
            .catalog(catalog.clone()),
    )?
    .sink(
        ComponentName::try_new("sink")?,
        Box::new(Collect {
            descriptor: descriptor(
                sink.clone(),
                "in",
                PortDirection::Input,
                &QueryChangeCodec::schema(),
            ),
            events: results.clone(),
        }),
    )
    .connect(
        EdgeDefinition::new(
            source_out,
            Endpoint::new(id.clone(), PortId::try_new("in")?),
        ),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .connect(
        EdgeDefinition::new(
            Endpoint::new(id.clone(), PortId::try_new("out")?),
            Endpoint::new(sink, PortId::try_new("in")?),
        ),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    );
    let start = Instant::now();
    let snapshot = graph_run::observe(builder, move |_| {
        Box::pin(async move {
            graph_run::eventually("every update to be committed", || {
                owner
                    .snapshot()
                    .checkpoints
                    .values()
                    .any(|checkpoint| checkpoint.sequence == last)
            })
            .await;
            catalog
                .snapshot(&id, std::time::Duration::from_secs(5))
                .await
                .expect("snapshot")
        })
    })
    .await;
    let wall_ns = start.elapsed().as_nanos();
    assert_eq!(snapshot.rows.len(), 12);
    for record in snapshot.rows.values() {
        let row = QueryChangeCodec::decode_row(record)?;
        let value = serde_json::to_value(row.values)?;
        assert_eq!(value["ready"].as_f64(), Some(0.0));
    }
    // Each readiness update changes every workload's readiness total.
    let results = results.lock().expect("results").clone();
    assert!(results.len() >= 40);
    for (iteration, envelope) in results[results.len() - 40..].iter().enumerate() {
        let ready = if iteration % 2 == 0 { 2.0 } else { 0.0 };
        let changes = QueryChangeCodec::to_legacy_result(envelope)?.results;
        assert_eq!(changes.len(), 12, "update {iteration}: {changes:?}");
        for change in changes {
            let drasi_lib::channels::ResultDiff::Aggregation { after, .. } = change else {
                panic!("update {iteration}: expected an aggregate row update, got {change:?}");
            };
            assert_eq!(after["ready"].as_f64(), Some(ready));
        }
    }
    Ok(json!({
        "provider":name,"updates":40,"validated_rows_per_update":12,
        "wall_ns":wall_ns.to_string(),
        "scope":"graph processing through the query plugin, including startup",
    }))
}

#[tokio::test]
async fn bare_memory_provider_processes_validated_context_updates() -> anyhow::Result<()> {
    write_report(
        &measure(
            fixture_support::component_id(1),
            "bare-memory",
            Arc::new(InMemoryComputationProvider),
        )
        .await?,
    )
}

fn write_report(report: &Value) -> anyhow::Result<()> {
    let mut output = std::io::stdout().lock();
    serde_json::to_writer(&mut output, report)?;
    output.write_all(b"\n")?;
    Ok(())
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

/// Running a graph while observing it.
#[allow(dead_code)]
mod graph_run {
    use std::time::Duration;

    use drasi_lib::computation::v1::*;

    /// Wait until `condition` holds, polling the running graph's observations.
    pub async fn eventually(what: &str, mut condition: impl FnMut() -> bool) {
        tokio::time::timeout(Duration::from_secs(15), async {
            while !condition() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
    }

    /// Run `builder` until `observe` finishes, then cancel it.
    pub async fn observe<T>(
        builder: ComputationGraphBuilder,
        observe: impl FnOnce(GraphControl) -> futures::future::BoxFuture<'static, T>,
    ) -> T {
        let mut graph = builder.build().expect("graph");
        let run = graph.start().expect("scope");
        let control = run.control();
        let observation = observe(control.clone());
        let (result, observed) = tokio::join!(run, async move {
            let observed = observation.await;
            control.cancel();
            observed
        });
        assert!(matches!(result, Err(GraphError::Cancelled)), "{result:?}");
        observed
    }

    /// The failure of `component`, if it has failed. A failed component is
    /// held for inspection while the graph keeps running.
    pub fn failure(control: &GraphControl, component: &ComponentId) -> Option<String> {
        control
            .observed()
            .components
            .get(component)
            .and_then(|observed| observed.failure.clone())
            .map(|failure| format!("{:#}", failure.cause))
    }

    /// Run `builder` until the graph ends, `component` fails or `done`
    /// holds, then cancel it. Returns the graph's error or the component's
    /// failure.
    pub async fn until(
        builder: ComputationGraphBuilder,
        component: &ComponentId,
        mut done: impl FnMut() -> bool,
    ) -> Option<String> {
        let mut graph = builder.build().expect("graph");
        let run = graph.start().expect("scope");
        let control = run.control();
        tokio::pin!(run);
        let (outcome, ended) = tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                tokio::select! {
                    result = &mut run => {
                        return (result.err().map(|error| format!("{error:#}")), true);
                    }
                    _ = tokio::time::sleep(Duration::from_millis(5)) => {
                        if let Some(failure) = failure(&control, component) {
                            return (Some(failure), false);
                        }
                        if done() {
                            return (None, false);
                        }
                    }
                }
            }
        })
        .await
        .expect("graph neither ended, failed nor finished");
        if !ended {
            control.cancel();
            let _ = run.await;
        }
        outcome
    }
}
