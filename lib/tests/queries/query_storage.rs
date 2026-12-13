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
    graph::IndexProvider,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_lib::graph::*;
use std::{
    collections::VecDeque,
    num::NonZeroUsize,
    sync::{Arc, Mutex},
    time::Duration,
};

fn definition(query: &str) -> ContinuousQueryDefinition {
    ContinuousQueryDefinition {
        graph_id: "query-storage".into(),
        id: fixture_support::component_id(46),
        query: query.into(),
        language: GraphQueryLanguage::Cypher,
        output_stream: StreamId::try_new("query/out").expect("stream"),
        outbox_capacity: NonZeroUsize::new(8).expect("capacity"),
    }
}
fn input(name: &str, sequence: u64) -> ChangeEnvelope {
    GraphChangeCodec::encode_change(
        SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new("source", name),
                    labels: Arc::from([Arc::from("Item")]),
                    effective_from: 1000,
                },
                properties: ElementPropertyMap::from(serde_json::json!({"name":name})),
            },
        },
        StreamId::try_new("source/out").expect("stream"),
        sequence,
        None,
    )
    .expect("input")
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
impl Component for Collect {
    fn description(&self) -> ComponentDescription {
        ComponentDescription::undeclared()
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

/// What one graph run of the query over a provider observed.
struct Run {
    failure: Option<String>,
    output: Vec<ChangeEnvelope>,
    rows: usize,
}

/// Run the plugin query `text` over `provider` and `inputs` until it has
/// published `expected` envelopes or failed, then read its row count.
async fn run(
    graph: &str,
    provider: Arc<dyn IndexProvider>,
    publication: QueryPublicationMode,
    text: &str,
    inputs: Vec<ChangeEnvelope>,
    expected: usize,
) -> Run {
    let definition = definition(text);
    let query = definition.id.clone();
    let source = fixture_support::component_id(1);
    let reaction = fixture_support::component_id(2);
    let events = Arc::new(Mutex::new(Vec::new()));
    let source_out = Endpoint::new(source.clone(), PortId::try_new("out").unwrap());
    let builder = plugin_query::add(
        Graph::builder(graph)
            .source(
                ComponentName::try_new("source").unwrap(),
                Box::new(Feed {
                    descriptor: descriptor(
                        source,
                        "out",
                        PortDirection::Output,
                        &GraphChangeCodec::schema(),
                    ),
                    events: inputs.into(),
                }),
            )
            .bind_stream(source_out.clone(), StreamId::try_new("source/out").unwrap()),
        ComponentName::try_new("query").unwrap(),
        &definition,
        plugin_query::Bindings::default()
            .provider(provider)
            .publication(publication),
    )
    .expect("plugin query")
    .reaction(
        ComponentName::try_new("reaction").unwrap(),
        Box::new(Collect {
            descriptor: descriptor(
                reaction.clone(),
                "in",
                PortDirection::Input,
                &QueryChangeCodec::schema(),
            ),
            events: events.clone(),
        }),
    )
    .connect(
        EdgeDefinition::new(
            source_out,
            Endpoint::new(query.clone(), PortId::try_new("in").unwrap()),
        ),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .connect(
        EdgeDefinition::new(
            Endpoint::new(query.clone(), PortId::try_new("out").unwrap()),
            Endpoint::new(reaction, PortId::try_new("in").unwrap()),
        ),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    );
    let delivered = events.clone();
    let (failure, rows) = graph_run::observe(builder, move |control| {
        Box::pin(async move {
            tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    if let Some(failure) = graph_run::failure(&control, &query) {
                        return (Some(failure), 0);
                    }
                    if delivered.lock().unwrap().len() >= expected {
                        if let Ok(snapshot) = plugin_query::snapshot_within(
                            &control,
                            &query,
                            Duration::from_millis(50),
                        )
                        .await
                        {
                            return (None, snapshot.rows.len());
                        }
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("query neither published nor failed")
        })
    })
    .await;
    let output = events.lock().unwrap().clone();
    Run {
        failure,
        output,
        rows,
    }
}

fn rocks(path: &std::path::Path) -> Arc<dyn IndexProvider> {
    Arc::new(drasi_index_rocksdb::testing::provider(path))
}

#[tokio::test]
async fn compatibility_failure_before_any_output_leaves_a_durable_pre_evaluation_fence() {
    let temp = tempfile::tempdir().expect("temp");
    let provider = rocks(temp.path());
    let text = "MATCH (n:Item) RETURN size(42) AS invalid";
    let failed = run(
        "query-storage",
        provider.clone(),
        QueryPublicationMode::NonAtomic,
        text,
        vec![input("one", 1)],
        1,
    )
    .await;
    assert!(
        failed.failure.is_some(),
        "an invalid evaluation must fail the query"
    );
    assert!(failed.output.is_empty());
    let reopened = run(
        "query-storage",
        provider.clone(),
        QueryPublicationMode::NonAtomic,
        text,
        Vec::new(),
        usize::MAX,
    )
    .await;
    let failure = reopened
        .failure
        .expect("an uncertain query cannot silently resume");
    assert!(failure.contains("publication is incomplete"), "{failure}");
}

#[tokio::test]
async fn graph_scopes_keep_same_named_queries_in_different_instances_isolated() {
    let temp = tempfile::tempdir().expect("temp");
    let provider = rocks(temp.path());
    let text = "MATCH (n:Item) RETURN n.name AS name";
    let first = run(
        "one",
        provider.clone(),
        QueryPublicationMode::NonAtomic,
        text,
        vec![input("one", 1)],
        1,
    )
    .await;
    assert_eq!(first.failure, None);
    assert_eq!(first.rows, 1);
    let isolated = run(
        "two",
        provider.clone(),
        QueryPublicationMode::NonAtomic,
        text,
        Vec::new(),
        0,
    )
    .await;
    assert_eq!(isolated.failure, None);
    assert_eq!(isolated.rows, 0, "isolated rows");
    let second = run(
        "two",
        provider.clone(),
        QueryPublicationMode::NonAtomic,
        text,
        vec![input("one", 1)],
        1,
    )
    .await;
    assert_eq!(second.output.len(), 1, "independent checkpoint");
}
