// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#![cfg(test)]

#[path = "support/mod.rs"]
mod fixture_support;
#[path = "query_support/mod.rs"]
mod query_support;

use std::{
    collections::VecDeque,
    num::NonZeroUsize,
    sync::{Arc, Mutex},
};

use async_trait::async_trait;

use bytes::Bytes;
use drasi_core::{
    computation::InMemoryComputationProvider,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_lib::{
    channels::{SourceEvent, SourceEventWrapper},
    computation::v1::*,
};

fn change(id: &str, label: &str, value: i64) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("records", id),
                labels: Arc::from([Arc::from(label)]),
                effective_from: 1000,
            },
            properties: ElementPropertyMap::from(serde_json::json!({"value":value})),
        },
    }
}

fn raw(emission: u64) -> ChangeEnvelope {
    GraphChangeCodec::encode_source_event(
        Arc::new(SourceEventWrapper {
            source_id: drasi_core_types::ComponentId::try_new(
                "00000000-0000-0000-0000-0000000002d8",
            )
            .expect("fixture UUID"),
            event: SourceEvent::Change(change("raw", "Raw", 1)),
            timestamp: chrono::DateTime::from_timestamp(1_700_000_000, 0).expect("timestamp"),
            sequence: 42,
            source_position: Some(Bytes::from_static(b"source-position")),
            profiling: None,
        }),
        &fixture_support::component_id(728),
        StreamId::try_new("postgres/out").expect("stream"),
        emission,
        None,
    )
    .expect("raw source event")
}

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

/// Derives two `Derived` records from each upstream result, keeping the
/// upstream result's source provenance.
struct Derive {
    descriptor: ComponentDescriptor,
    sequence: u64,
    provenance: Arc<Mutex<Vec<bool>>>,
}
#[async_trait]
impl ComputationComponent for Derive {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    fn recovery_contract(&self) -> ComponentRecovery {
        ComponentRecovery::stateless()
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl Transformer for Derive {
    async fn transform(&mut self, input: InputEnvelope) -> anyhow::Result<Vec<OutputEnvelope>> {
        let cause = input.envelope;
        let mut output = Vec::new();
        for _ in 0..2 {
            self.sequence += 1;
            let derived = GraphChangeCodec::derive_changes_with_ordering(
                &cause,
                &[change(
                    &format!("derived-{}", self.sequence),
                    "Derived",
                    self.sequence as i64,
                )],
                StreamId::try_new("derived/out")?,
                self.sequence,
                ChangeOrdering::EventTime,
            )?;
            self.provenance.lock().unwrap().push(
                GraphChangeCodec::source_metadata(&derived)?
                    == GraphChangeCodec::source_metadata(&raw(1))?
                    && derived.system().source_position() == cause.system().source_position()
                    && derived.lineage().is_some(),
            );
            output.push(OutputEnvelope {
                execution_context: Default::default(),
                port: PortId::try_new("out")?,
                envelope: derived,
            });
        }
        Ok(output)
    }
}

fn ports(id: ComponentId, ports: &[(&str, PortDirection)]) -> ComponentDescriptor {
    ComponentDescriptor::try_new(
        id,
        ports
            .iter()
            .map(|(name, direction)| {
                PortDescriptor::new(
                    PortId::try_new(*name).unwrap(),
                    *direction,
                    GraphChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )
            })
            .collect(),
    )
    .unwrap()
}

fn definition(id: ComponentId, stream: &str, text: &str) -> ContinuousQueryDefinition {
    ContinuousQueryDefinition {
        graph_id: "provenance-diamond".into(),
        id,
        query: text.into(),
        language: ComputationQueryLanguage::Cypher,
        output_stream: StreamId::try_new(stream).expect("stream"),
        outbox_capacity: NonZeroUsize::new(8).expect("capacity"),
    }
}

/// A raw source feeds an upstream query and, directly, a downstream query;
/// records derived from the upstream results reach the downstream query
/// through a stateless relay. The derived records carry the raw source's
/// provenance, but their own progress: the raw input's source checkpoint
/// must not suppress them.
#[tokio::test]
async fn raw_and_derived_diamond_inputs_keep_distinct_progress_without_losing_provenance(
) -> anyhow::Result<()> {
    let source = fixture_support::component_id(728);
    let upstream = fixture_support::component_id(45);
    let downstream = fixture_support::component_id(46);
    let relay = fixture_support::component_id(729);
    let endpoint =
        |id: &ComponentId, port: &str| Endpoint::new(id.clone(), PortId::try_new(port).unwrap());
    let edge = |from: Endpoint, to: Endpoint| EdgeDefinition::new(from, to);
    let catalog = QueryResultsCatalog::new("provenance-diamond")?;
    let provenance = Arc::new(Mutex::new(Vec::new()));
    let mut builder = ComputationGraph::builder("provenance-diamond")
        .source(
            ComponentName::try_new("postgres")?,
            Box::new(Feed {
                descriptor: ports(source.clone(), &[("out", PortDirection::Output)]),
                events: VecDeque::from([raw(1)]),
            }),
        )
        .bind_stream(endpoint(&source, "out"), StreamId::try_new("postgres/out")?)
        .transformer(
            ComponentName::try_new("derive")?,
            Box::new(Derive {
                descriptor: ports(
                    relay.clone(),
                    &[("in", PortDirection::Input), ("out", PortDirection::Output)],
                ),
                sequence: 0,
                provenance: provenance.clone(),
            }),
        )
        .bind_stream(endpoint(&relay, "out"), StreamId::try_new("derived/out")?);
    builder = plugin_query::add(
        builder,
        ComponentName::try_new("upstream")?,
        &definition(
            upstream.clone(),
            "upstream/out",
            "MATCH (n:Raw) RETURN n.value AS value",
        ),
        plugin_query::Bindings::default(),
    )?;
    builder = plugin_query::add(
        builder,
        ComponentName::try_new("downstream")?,
        &definition(
            downstream.clone(),
            "downstream/out",
            "MATCH (n:Derived) RETURN n.value AS value",
        ),
        plugin_query::Bindings::default().catalog(catalog.clone()),
    )?
    .connect(
        edge(endpoint(&source, "out"), endpoint(&upstream, "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .connect(
        edge(endpoint(&source, "out"), endpoint(&downstream, "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .connect(
        edge(endpoint(&upstream, "out"), endpoint(&relay, "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .connect(
        edge(endpoint(&relay, "out"), endpoint(&downstream, "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    );
    let rows = graph_run::observe(builder, move |_| {
        Box::pin(async move {
            let mut rows = Vec::new();
            let reached = tokio::time::timeout(std::time::Duration::from_secs(15), async {
                loop {
                    rows = plugin_query::rows(&catalog, &downstream).await.unwrap();
                    if rows.len() == 2 {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            })
            .await;
            assert!(
                reached.is_ok(),
                "derived emission was suppressed by causal source progress: {rows:?}"
            );
            rows
        })
    })
    .await;
    assert_eq!(rows.len(), 2);
    assert_eq!(*provenance.lock().unwrap(), [true, true]);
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
