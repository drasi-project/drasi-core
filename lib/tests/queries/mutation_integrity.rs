// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

#![cfg(test)]

use crate::support as fixture_support;
use crate::support::query as query_support;
use fixture_support::graph_run;
use query_support::plugin_query;

use std::{
    collections::{BTreeMap, VecDeque},
    num::NonZeroUsize,
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;

use drasi_core::{
    evaluation::{
        functions::{aggregation::ValueAccumulator, FunctionRegistry},
        variable_value::VariableValue,
        EvaluationError,
    },
    graph::{IndexProvider, QueryExecution, QueryExecutionError},
    interface::{IndexError, ResultKey, ResultOwner},
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
    query::QueryBuilder,
};
use drasi_lib::graph::*;
use drasi_query_cypher::CypherParser;
use serde_json::json;

const GRAPH: &str = "mutation-integrity";
const QUERY: &str = "00000000-0000-4000-8000-000000000001";
const TEXT: &str = "MATCH (n:Item) RETURN n.key AS key, n.value AS value";
/// The source and ID of the element that ends every cycle.
const MARKER: (&str, &str) = ("marker", "0");

fn provider(path: &std::path::Path) -> Arc<dyn IndexProvider> {
    Arc::new(drasi_index_rocksdb::testing::provider(path))
}

fn metadata(source: &str, id: &str, time: u64) -> ElementMetadata {
    ElementMetadata {
        reference: ElementReference::new(source, id),
        labels: Arc::from([Arc::from("Item")]),
        effective_from: time,
    }
}

fn node(source: &str, id: &str, time: u64, value: i64) -> Element {
    Element::Node {
        metadata: metadata(source, id, time),
        properties: ElementPropertyMap::from(json!({"key":format!("{source}/{id}"),"value":value})),
    }
}

fn input(sequence: u64, change: SourceChange) -> ChangeEnvelope {
    GraphChangeCodec::encode_change(change, stream(), sequence, None).unwrap()
}

fn stream() -> StreamId {
    StreamId::try_new("source/out").unwrap()
}

fn definition() -> ContinuousQueryDefinition {
    ContinuousQueryDefinition {
        graph_id: GRAPH.into(),
        id: ComponentId::try_new(QUERY).unwrap(),
        query: TEXT.into(),
        language: GraphQueryLanguage::Cypher,
        output_stream: StreamId::try_new("query/out").unwrap(),
        outbox_capacity: NonZeroUsize::new(512).unwrap(),
    }
}

/// Emits its events once `release` resolves, then stays open.
struct GatedFeed {
    descriptor: ComponentDescriptor,
    release: Option<tokio::sync::oneshot::Receiver<()>>,
    events: VecDeque<ChangeEnvelope>,
}
#[async_trait]
impl Component for GatedFeed {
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
impl EnvelopeSource for GatedFeed {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        if let Some(release) = self.release.take() {
            let _ = release.await;
        }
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

fn rows(snapshot: &plugin_query::Results) -> BTreeMap<String, VariableValue> {
    snapshot
        .rows
        .values()
        .map(|record| {
            let row = QueryChangeCodec::decode_row(record).unwrap();
            let VariableValue::String(key) = row.values.get("key").unwrap() else {
                panic!("unexpected key in {:?}", row.values);
            };
            (key.clone(), row.values.get("value").unwrap().clone())
        })
        .collect()
}

fn checkpoint(progress: &QuerySourceProgress) -> Option<u64> {
    progress
        .snapshot()
        .checkpoints
        .get(&SourceProgressKey::Stream(stream()))
        .map(|checkpoint| checkpoint.sequence)
}

async fn persisted_model() {
    let temp = tempfile::tempdir().unwrap();
    let provider = provider(temp.path());
    let mut model: BTreeMap<String, (u64, Option<i64>)> = BTreeMap::new();
    let mut sequence = 0;
    let mut random = 0x5316_2635_u64;
    let mut last_input: Option<ChangeEnvelope> = None;
    let expected = |model: &BTreeMap<String, (u64, Option<i64>)>| {
        model
            .iter()
            .filter_map(|(key, (_, value))| {
                value.map(|value| (key.clone(), VariableValue::from(json!(value))))
            })
            .collect::<BTreeMap<_, _>>()
    };
    for cycle in 0..6 {
        let reconstructed = expected(&model);
        let recovered = sequence;
        // The last input of the previous incarnation is replayed first: its
        // committed checkpoint deduplicates it.
        let mut events: VecDeque<_> = last_input.iter().cloned().collect();
        for _ in 0..64 {
            random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
            let source = if random & 1 == 0 { "a" } else { "b" };
            let id = format!("{}", (random >> 8) % 7);
            let key = format!("{source}/{id}");
            let time = 1 + cycle * 40 + ((random >> 16) % 80);
            let value = ((random >> 24) % 100) as i64;
            let delete = (random >> 32).is_multiple_of(5);
            let change = if delete {
                SourceChange::Delete {
                    metadata: metadata(source, &id, time),
                }
            } else if random & 2 == 0 {
                SourceChange::Insert {
                    element: node(source, &id, time, value),
                }
            } else {
                SourceChange::Update {
                    removed_properties: Default::default(),
                    element: node(source, &id, time, value),
                }
            };
            if model.get(&key).is_none_or(|(latest, _)| time >= *latest) {
                model.insert(key, (time, (!delete).then_some(value)));
            }
            sequence += 1;
            events.push_back(input(sequence, change));
        }
        // Each cycle ends with a marker whose row changes every cycle. The
        // query publishes an input's result rows just after its checkpoint,
        // so the checkpoint alone does not prove the rows are readable; a
        // snapshot showing the marker proves every earlier input's are.
        let marker_time = 1_000 + cycle;
        let marker = node(MARKER.0, MARKER.1, marker_time, cycle as i64);
        model.insert(
            format!("{}/{}", MARKER.0, MARKER.1),
            (marker_time, Some(cycle as i64)),
        );
        sequence += 1;
        let marker = input(
            sequence,
            if cycle == 0 {
                SourceChange::Insert { element: marker }
            } else {
                SourceChange::Update {
                    removed_properties: Default::default(),
                    element: marker,
                }
            },
        );
        events.push_back(marker.clone());
        last_input = Some(marker);
        let final_rows = expected(&model);
        let last = sequence;
        let progress = Arc::new(
            QuerySourceProgress::new(GRAPH, ComponentId::try_new(QUERY).unwrap()).unwrap(),
        );
        let source = ComponentId::try_new("00000000-0000-4000-8000-000000000003").unwrap();
        let source_out = Endpoint::new(source.clone(), PortId::try_new("out").unwrap());
        let (release, gate) = tokio::sync::oneshot::channel();
        let builder = plugin_query::add(
            Graph::builder(GRAPH)
                .source(
                    ComponentName::try_new("source").unwrap(),
                    Box::new(GatedFeed {
                        descriptor: ComponentDescriptor::try_new(
                            source,
                            vec![PortDescriptor::new(
                                PortId::try_new("out").unwrap(),
                                PortDirection::Output,
                                GraphChangeCodec::schema().descriptor().clone(),
                                PipeRequirements::default(),
                            )],
                        )
                        .unwrap(),
                        release: Some(gate),
                        events,
                    }),
                )
                .bind_stream(source_out.clone(), stream())
                .connect(
                    EdgeDefinition::new(
                        source_out,
                        Endpoint::new(
                            ComponentId::try_new(QUERY).unwrap(),
                            PortId::try_new("in").unwrap(),
                        ),
                    ),
                    Box::new(BoundedPipeConfig { capacity: 1 }),
                ),
            ComponentName::try_new("query").unwrap(),
            &definition(),
            plugin_query::Bindings::default()
                .provider(provider.clone())
                .progress(progress.clone()),
        )
        .unwrap();
        graph_run::observe(builder, move |control| {
            Box::pin(async move {
                let query = ComponentId::try_new(QUERY).unwrap();
                // The read waits for the query's readiness after recovery;
                // its bound is only a hang guard within the scenario's own.
                let read = || async {
                    plugin_query::snapshot_within(&control, &query, Duration::from_secs(60))
                        .await
                        .unwrap()
                };
                let before = read().await;
                assert_eq!(rows(&before), reconstructed, "reconstruction {cycle}");
                if recovered != 0 {
                    assert_eq!(checkpoint(&progress), Some(recovered));
                }
                release.send(()).unwrap();
                graph_run::eventually("the cycle's last input to commit", || {
                    checkpoint(&progress) == Some(last)
                })
                .await;
                let marker = VariableValue::from(json!(cycle));
                let after = loop {
                    let after = rows(&read().await);
                    if after.get(&format!("{}/{}", MARKER.0, MARKER.1)) == Some(&marker) {
                        break after;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                };
                assert_eq!(after, final_rows, "cycle {cycle}");
            })
        })
        .await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn persistent_mutations_match_independent_model_current_thread() {
    tokio::time::timeout(Duration::from_secs(60), persisted_model())
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persistent_mutations_match_independent_model_multi_thread() {
    tokio::time::timeout(Duration::from_secs(60), persisted_model())
        .await
        .unwrap();
}

async fn core_query(provider: &Arc<dyn IndexProvider>) -> QueryExecution {
    let functions = Arc::new(FunctionRegistry::new());
    QueryExecution::try_build(
        QueryBuilder::new(TEXT, Arc::new(CypherParser::new(functions.clone())))
            .with_function_registry(functions),
        provider
            .create_indexes(GRAPH, &ComponentId::try_new(QUERY).unwrap())
            .await
            .unwrap(),
    )
    .await
    .unwrap()
}

async fn assert_element(query: &QueryExecution, value: Option<i64>, deleted_at: Option<u64>) {
    let reference = ElementReference::new("a", "one");
    let mut stored = None;
    let mut tombstone = None;
    query
        .resource_transaction(|| async {
            stored = query
                .resources()
                .indexes()
                .element_index
                .get_element(&reference)
                .await?;
            tombstone = query
                .resources()
                .indexes()
                .result_index
                .get(
                    &ResultKey::Element(reference.clone()),
                    &ResultOwner::ElementTombstone,
                )
                .await?;
            Ok(())
        })
        .await
        .unwrap();
    match (stored, value) {
        (Some(element), Some(value)) => {
            assert_eq!(element.get_property("value"), &(&json!(value)).into())
        }
        (None, None) => {}
        (stored, value) => panic!("unexpected element {stored:?}, expected {value:?}"),
    }
    match (tombstone, deleted_at) {
        (Some(ValueAccumulator::TimeMarker { timestamp }), Some(expected)) => {
            assert_eq!(timestamp, expected)
        }
        (None, None) => {}
        (stored, expected) => panic!("unexpected tombstone {stored:?}, expected {expected:?}"),
    }
}

#[tokio::test]
async fn deletion_and_recreation_frontiers_share_the_real_index_transaction() {
    let temp = tempfile::tempdir().unwrap();
    let provider = provider(temp.path());
    {
        let query = core_query(&provider).await;
        query
            .process_source_change(SourceChange::Insert {
                element: node("a", "one", 10, 1),
            })
            .await
            .unwrap();
        let transaction = query.resources().atomic_result_transaction().unwrap();
        let failure = query
            .process_source_changes_with_result_hook(
                vec![SourceChange::Delete {
                    metadata: metadata("a", "one", 30),
                }],
                Some(&transaction),
                |_| async { Err(IndexError::IoError) },
            )
            .await
            .unwrap_err();
        assert!(matches!(
            failure,
            QueryExecutionError::Index(IndexError::IoError)
        ));
        query.shutdown().await.unwrap();
    }
    {
        let query = core_query(&provider).await;
        assert_element(&query, Some(1), None).await;
        query
            .process_source_change(SourceChange::Update {
                removed_properties: Default::default(),
                element: node("a", "one", 20, 2),
            })
            .await
            .unwrap();
        query
            .process_source_change(SourceChange::Delete {
                metadata: metadata("a", "one", 30),
            })
            .await
            .unwrap();
        let transaction = query.resources().atomic_result_transaction().unwrap();
        let failure = query
            .process_source_changes_with_result_hook(
                vec![SourceChange::Insert {
                    element: node("a", "one", 40, 4),
                }],
                Some(&transaction),
                |_| async { Err(IndexError::IoError) },
            )
            .await
            .unwrap_err();
        assert!(matches!(
            failure,
            QueryExecutionError::Index(IndexError::IoError)
        ));
        query.shutdown().await.unwrap();
    }
    let query = core_query(&provider).await;
    assert_element(&query, None, Some(30)).await;
    assert!(query
        .process_source_change(SourceChange::Insert {
            element: node("a", "one", 20, 2)
        })
        .await
        .unwrap()
        .is_empty());
    query
        .process_source_change(SourceChange::Insert {
            element: node("a", "one", 50, 5),
        })
        .await
        .unwrap();
    assert_element(&query, Some(5), None).await;
    query.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelled_delete_rolls_back_the_frontier_and_cross_kind_batch_rolls_back_every_change() {
    let temp = tempfile::tempdir().unwrap();
    let provider = provider(temp.path());
    {
        let query = core_query(&provider).await;
        query
            .process_source_change(SourceChange::Insert {
                element: node("a", "one", 10, 1),
            })
            .await
            .unwrap();
        let transaction = query.resources().atomic_result_transaction().unwrap();
        let entered = tokio::sync::Notify::new();
        {
            let work = query.process_source_changes_with_result_hook(
                vec![SourceChange::Delete {
                    metadata: metadata("a", "one", 30),
                }],
                Some(&transaction),
                |_| async {
                    entered.notify_one();
                    std::future::pending::<std::result::Result<(), IndexError>>().await
                },
            );
            tokio::pin!(work);
            tokio::select! {
                result = &mut work => panic!("gated commit completed: {result:?}"),
                _ = entered.notified() => {}
            }
        }
        assert!(query.recovery_required());
        query.shutdown().await.unwrap();
    }
    {
        let query = core_query(&provider).await;
        assert_element(&query, Some(1), None).await;
        let transaction = query.resources().atomic_result_transaction().unwrap();
        let failure = query
            .process_source_changes_with_result_hook(
                vec![
                    SourceChange::Update {
                        removed_properties: Default::default(),
                        element: node("a", "one", 20, 2),
                    },
                    SourceChange::Insert {
                        element: Element::Relation {
                            metadata: metadata("a", "one", 21),
                            in_node: ElementReference::new("a", "left"),
                            out_node: ElementReference::new("a", "right"),
                            properties: ElementPropertyMap::new(),
                        },
                    },
                ],
                Some(&transaction),
                |_| async { panic!("invalid batch must not reach the output hook") },
            )
            .await
            .unwrap_err();
        assert!(matches!(
            failure,
            QueryExecutionError::Evaluation(EvaluationError::ElementKindConflict { .. })
        ));
        query.shutdown().await.unwrap();
    }
    let query = core_query(&provider).await;
    assert_element(&query, Some(1), None).await;
    query
        .process_source_change(SourceChange::Update {
            removed_properties: Default::default(),
            element: node("a", "one", 15, 15),
        })
        .await
        .unwrap();
    assert_element(&query, Some(15), None).await;
    query.shutdown().await.unwrap();
}
