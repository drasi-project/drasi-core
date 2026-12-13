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

use crate::support as fixture_support;
use crate::support::query as query_support;
use fixture_support::graph_run;
use query_support::plugin_query;

use async_trait::async_trait;
use drasi_core::{
    graph::{InMemoryIndexProvider, IndexBundle, IndexProvider},
    interface::{
        ElementIndex, IndexError, MiddlewareError, MiddlewareSetupError, SourceMiddleware,
        SourceMiddlewareFactory,
    },
    middleware::MiddlewareTypeRegistry,
    models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
        SourceMiddlewareConfig,
    },
};
use drasi_lib::{
    channels::{SourceEvent, SourceEventWrapper},
    config::{QueryJoinConfig, QueryJoinKeyConfig},
    graph::*,
};
use std::{
    collections::VecDeque,
    num::NonZeroUsize,
    result::Result,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
};

struct PrefixFactory(Arc<AtomicUsize>);
struct Prefix {
    value: String,
    calls: Arc<AtomicUsize>,
}
impl SourceMiddlewareFactory for PrefixFactory {
    fn name(&self) -> String {
        "prefix".into()
    }
    fn create(
        &self,
        config: &SourceMiddlewareConfig,
    ) -> Result<Arc<dyn SourceMiddleware>, MiddlewareSetupError> {
        Ok(Arc::new(Prefix {
            value: config.config["value"]
                .as_str()
                .ok_or_else(|| MiddlewareSetupError::InvalidConfiguration("missing prefix".into()))?
                .into(),
            calls: self.0.clone(),
        }))
    }
}
#[async_trait]
impl SourceMiddleware for Prefix {
    async fn process(
        &self,
        change: SourceChange,
        _: &dyn ElementIndex,
    ) -> Result<Vec<SourceChange>, MiddlewareError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let SourceChange::Insert {
            element:
                Element::Node {
                    metadata,
                    mut properties,
                },
        } = change
        else {
            return Err(MiddlewareError::SourceChangeError(
                "test accepts inserts".into(),
            ));
        };
        if let drasi_core::models::ElementValue::String(name) = &properties["name"] {
            properties.insert(
                "name",
                drasi_core::models::ElementValue::String(format!("{}{name}", self.value).into()),
            );
        }
        Ok(vec![SourceChange::Insert {
            element: Element::Node {
                metadata,
                properties,
            },
        }])
    }
}
fn config() -> drasi_lib::config::AssignedQueryConfig {
    drasi_lib::Query::cypher(
        drasi_core_types::ComponentName::try_new("joined").expect("fixture component name"),
    )
    .query("MATCH (o:Order)-[:PLACED_BY]->(c:Customer) RETURN o.name AS item, c.name AS customer")
    .with_input_pipeline_by_id(fixture_support::component_id(1), vec!["normalize".into()])
    .with_input_by_id(fixture_support::component_id(2))
    .with_middleware(SourceMiddlewareConfig::new(
        "prefix",
        "normalize",
        serde_json::json!({"value":"normalized:"})
            .as_object()
            .expect("object")
            .clone(),
    ))
    .with_joins(vec![QueryJoinConfig {
        id: "PLACED_BY".into(),
        keys: vec![
            QueryJoinKeyConfig {
                label: "Order".into(),
                property: "customerId".into(),
            },
            QueryJoinKeyConfig {
                label: "Customer".into(),
                property: "id".into(),
            },
        ],
    }])
    .build()
    .with_assigned_id(fixture_support::component_id(752))
}
fn definition(config: &drasi_lib::config::AssignedQueryConfig) -> ContinuousQueryDefinition {
    ContinuousQueryDefinition {
        graph_id: "configured".into(),
        id: config.id.clone(),
        query: config.query.clone(),
        language: GraphQueryLanguage::Cypher,
        output_stream: StreamId::try_new("joined/out").expect("stream"),
        outbox_capacity: NonZeroUsize::new(8).expect("capacity"),
    }
}
fn input(
    id: ComponentId,
    source: &str,
    label: &str,
    properties: serde_json::Value,
) -> InputEnvelope {
    change_input(
        id,
        source,
        SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new(source, source),
                    labels: Arc::from([Arc::from(label)]),
                    effective_from: 1000,
                },
                properties: ElementPropertyMap::from(properties),
            },
        },
        1,
    )
}

fn change_input(
    id: ComponentId,
    source: &str,
    change: SourceChange,
    sequence: u64,
) -> InputEnvelope {
    InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in").expect("port"),
        envelope: GraphChangeCodec::encode_source_event(
            Arc::new(SourceEventWrapper {
                source_id: id.clone(),
                event: SourceEvent::Change(change),
                timestamp: chrono::DateTime::from_timestamp_millis(1000).expect("fixture time"),
                sequence,
                source_position: None,
                profiling: None,
            }),
            &id,
            StreamId::try_new(format!("{source}/out")).expect("stream"),
            sequence,
            None,
        )
        .expect("input"),
    }
}

/// A query plugin whose middleware registry holds `prefix` (counting its
/// calls into `calls`) or, without `calls`, is empty.
fn query_factory(calls: Option<Arc<AtomicUsize>>) -> Arc<dyn ComponentFactory> {
    let mut registry = MiddlewareTypeRegistry::new();
    if let Some(calls) = calls {
        registry.register(Arc::new(PrefixFactory(calls)));
    }
    drasi_host_sdk::plugins::PluginLibrary::from_definition(
        drasi_continuous_query::plugin_with_middleware_registry(Arc::new(registry))
            .expect("query plugin definition"),
    )
    .expect("query plugin ABI")
    .query_factory()
    .expect("query factory")
}

fn bindings(
    factory: Arc<dyn ComponentFactory>,
    provider: Arc<dyn IndexProvider>,
    settings: &QueryExecutionSettings,
) -> plugin_query::Bindings {
    plugin_query::Bindings::default()
        .factory(factory)
        .provider(provider)
        .execution(settings)
}

struct Feed {
    descriptor: ComponentDescriptor,
    events: VecDeque<ChangeEnvelope>,
}
#[async_trait]
impl Component for Feed {
    /// The test numbers its changes the same way in every process, so a
    /// subscriber that kept its position restarts from it (M1.a).
    fn claims(&self) -> drasi_lib::graph::InstanceClaims {
        drasi_lib::graph::InstanceClaims::new().providing(drasi_lib::graph::Claim::any_output(
            drasi_lib::graph::Capability::RestartableOutput,
        ))
    }
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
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
impl Component for Collect {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl EnvelopeReaction for Collect {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        self.events.lock().expect("results").push(input.envelope);
        Ok(())
    }
}

fn port(id: ComponentId, direction: PortDirection, schema: &Schema) -> ComponentDescriptor {
    ComponentDescriptor::try_new(
        id,
        vec![PortDescriptor::new(
            PortId::try_new(if direction == PortDirection::Input {
                "in"
            } else {
                "out"
            })
            .expect("port"),
            direction,
            schema.descriptor().clone(),
            PipeRequirements::default(),
        )],
    )
    .expect("descriptor")
}

/// The configured query fed by an orders source (component 1) and a
/// customers source (component 2), with a reaction (component 3) on its output.
fn joined_graph(
    query: &drasi_lib::config::AssignedQueryConfig,
    bindings: plugin_query::Bindings,
    orders: Vec<InputEnvelope>,
    customers: Vec<InputEnvelope>,
    events: Arc<Mutex<Vec<ChangeEnvelope>>>,
) -> anyhow::Result<GraphBuilder> {
    let endpoint = |id: ComponentId, port: &str| Endpoint::new(id, PortId::try_new(port).unwrap());
    let mut builder = Graph::builder("configured");
    for (id, name, inputs) in [
        (fixture_support::component_id(1), "orders", orders),
        (fixture_support::component_id(2), "customers", customers),
    ] {
        builder = builder
            .source(
                ComponentName::try_new(name)?,
                Box::new(Feed {
                    descriptor: port(
                        id.clone(),
                        PortDirection::Output,
                        &GraphChangeCodec::schema(),
                    ),
                    events: inputs.into_iter().map(|input| input.envelope).collect(),
                }),
            )
            .bind_stream(
                endpoint(id.clone(), "out"),
                StreamId::try_new(format!("{name}/out"))?,
            )
            .connect(
                EdgeDefinition::new(endpoint(id, "out"), endpoint(query.id.clone(), "in")),
                Box::new(BoundedPipeConfig { capacity: 1 }),
            );
    }
    let reaction = fixture_support::component_id(3);
    Ok(plugin_query::add(
        builder,
        ComponentName::try_new("joined")?,
        &definition(query),
        bindings,
    )?
    .reaction(
        ComponentName::try_new("reaction")?,
        Box::new(Collect {
            descriptor: port(
                reaction.clone(),
                PortDirection::Input,
                &QueryChangeCodec::schema(),
            ),
            events,
        }),
    )
    .connect(
        EdgeDefinition::new(endpoint(query.id.clone(), "out"), endpoint(reaction, "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    ))
}

fn customer() -> InputEnvelope {
    input(
        fixture_support::component_id(2),
        "customers",
        "Customer",
        serde_json::json!({"id":"C1","name":"Ada"}),
    )
}

fn order() -> InputEnvelope {
    input(
        fixture_support::component_id(1),
        "orders",
        "Order",
        serde_json::json!({"customerId":"C1","name":"order"}),
    )
}

#[tokio::test]
async fn query_executes_synthetic_joins_and_the_configured_source_middleware_pipeline() {
    let config = config();
    let calls = Arc::new(AtomicUsize::new(0));
    let settings =
        QueryExecutionSettings::from_configuration(&config).expect("fixture execution settings");
    let events = Arc::new(Mutex::new(Vec::new()));
    let builder = joined_graph(
        &config,
        bindings(
            query_factory(Some(calls.clone())),
            Arc::new(InMemoryIndexProvider),
            &settings,
        ),
        vec![order()],
        vec![customer()],
        events.clone(),
    )
    .expect("graph");
    let observed = events.clone();
    let failure =
        graph_run::until(builder, &config.id, || !observed.lock().unwrap().is_empty()).await;
    assert_eq!(failure, None);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "middleware applies only to orders"
    );
    let output = events.lock().unwrap().clone();
    let query_result = QueryChangeCodec::to_query_result(&output[0]).expect("result");
    assert!(
        matches!(&query_result.results[0], drasi_lib::channels::ResultDiff::Add { data, .. } if *data == serde_json::json!({"item":"normalized:order","customer":"Ada"}))
    );
}

struct CountingProvider(Arc<AtomicUsize>);
#[async_trait]
impl IndexProvider for CountingProvider {
    async fn create_indexes(
        &self,
        graph: &str,
        query: &drasi_core_types::ComponentId,
    ) -> Result<IndexBundle, IndexError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        InMemoryIndexProvider.create_indexes(graph, query).await
    }
    fn durability(&self) -> drasi_core::interface::StorageDurability {
        drasi_core::interface::StorageDurability::VOLATILE
    }
}

#[tokio::test]
async fn invalid_middleware_is_rejected_before_constructing_query_resources() {
    let config = config();
    let count = Arc::new(AtomicUsize::new(0));
    let settings =
        QueryExecutionSettings::from_configuration(&config).expect("fixture execution settings");
    let rejected = match joined_graph(
        &config,
        bindings(
            query_factory(None),
            Arc::new(CountingProvider(count.clone())),
            &settings,
        ),
        Vec::new(),
        Vec::new(),
        Arc::new(Mutex::new(Vec::new())),
    ) {
        Err(_) => true,
        Ok(builder) => match builder.build() {
            Err(_) => true,
            Ok(mut graph) => tokio::time::timeout(std::time::Duration::from_secs(15), async {
                let run = graph.start().expect("scope");
                let control = run.control();
                tokio::pin!(run);
                loop {
                    tokio::select! {
                        result = &mut run => return result.is_err(),
                        _ = tokio::time::sleep(std::time::Duration::from_millis(5)) => {
                            if graph_run::failure(&control, &config.id).is_some() {
                                control.cancel();
                                let _ = run.await;
                                return true;
                            }
                        }
                    }
                }
            })
            .await
            .expect("graph neither rejected nor failed the query"),
        },
    };
    assert!(rejected, "an unregistered middleware kind was accepted");
    assert_eq!(count.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn recovery_detects_changed_join_or_middleware_configuration() {
    use drasi_index_rocksdb::{
        provider::RocksDbGraphIndexProvider, RocksDbMemoryBudget, RocksIndexOptions,
    };
    let temp = tempfile::tempdir().expect("temp");
    let provider: Arc<dyn IndexProvider> = Arc::new(RocksDbGraphIndexProvider::new(
        temp.path(),
        RocksIndexOptions::new(
            false,
            false,
            RocksDbMemoryBudget::from_total_budget_bytes(32 << 20).expect("budget"),
        ),
    ));
    let config = config();
    let factory = query_factory(Some(Arc::new(AtomicUsize::new(0))));
    let settings =
        QueryExecutionSettings::from_configuration(&config).expect("fixture execution settings");
    let events = Arc::new(Mutex::new(Vec::new()));
    let observed = events.clone();
    let builder = joined_graph(
        &config,
        bindings(factory.clone(), provider.clone(), &settings),
        vec![order()],
        vec![customer()],
        events,
    )
    .expect("graph");
    assert_eq!(
        graph_run::until(builder, &config.id, || !observed.lock().unwrap().is_empty()).await,
        None
    );
    let mut changed = settings;
    changed.middleware[0]
        .config
        .insert("value".into(), "changed:".into());
    let builder = joined_graph(
        &config,
        bindings(factory, provider, &changed),
        Vec::new(),
        Vec::new(),
        Arc::new(Mutex::new(Vec::new())),
    )
    .expect("graph");
    let failure = graph_run::until(builder, &config.id, || false)
        .await
        .expect("configuration changed");
    assert!(failure.contains("configuration"), "{failure}");
}
