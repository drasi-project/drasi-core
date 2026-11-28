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

use super::managers;
use crate::test_helpers::creation::BuilderFixtures;
use crate::{
    application::ApplicationSourceHandle,
    channels::{ComponentStatus, QueryResult, ResultDiff},
    queries::Query,
    DrasiLib,
};
use drasi_core::models::{
    Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
};
use futures::StreamExt;
use serde_json::json;
use std::{collections::HashMap, sync::Arc, time::Duration};

fn assigned_id(core: &DrasiLib, name: &str) -> crate::ComponentId {
    core.component_by_name(&crate::ComponentName::try_new(name).unwrap())
        .unwrap()
        .id()
        .clone()
}

/// Graph sources deliver to queries through their bound output stream.
fn input_origin(source_id: &crate::ComponentId) -> serde_json::Value {
    json!(crate::computation::v1::QueryInputOrigin::Stream(
        crate::computation::v1::StreamId::try_new(format!("{source_id}/out")).unwrap()
    ))
}

async fn pipeline(
    text: &str,
    capacity: usize,
) -> (Arc<DrasiLib>, Arc<dyn Query>, ApplicationSourceHandle) {
    let (builder, source) = DrasiLib::builder()
        .with_query_factory(crate::computation::v1::test_query_factory())
        .with_id("runtime-parity")
        .with_application_source("source");
    let core = Arc::new(
        builder
            .with_query(
                crate::Query::cypher(
                    drasi_core_types::ComponentName::try_new("query")
                        .expect("fixture component name"),
                )
                .query(text)
                .from_input_by_name(
                    drasi_core_types::ComponentName::try_new("source")
                        .expect("fixture component name"),
                )
                .enable_bootstrap(false)
                .with_dispatch_buffer_capacity(capacity)
                .build()
                .unwrap(),
            )
            .build()
            .await
            .unwrap(),
    );
    let mut events = core.subscribe_all_component_events();
    core.start().await.unwrap();
    crate::test_helpers::wait_for_component_status_by_name(
        &mut events,
        &core.component_graph(),
        &crate::ComponentName::try_new("query").expect("fixture component name"),
        ComponentStatus::Running,
        Duration::from_secs(5),
    )
    .await;
    let query = managers::QueryManager(core.clone())
        .get_query_instance_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
        )
        .await
        .unwrap();

    {
        use crate::computation::{runtime::NativeQuery, v1::*};
        let native = query.as_any().downcast_ref::<NativeQuery>().unwrap();
        let snapshot = native.inspector().snapshot();
        let id = assigned_id(&core, "query");
        let specification = &snapshot.desired.specifications[&id];
        assert_eq!(specification.role, ComponentRole::Transformer);
        assert_eq!(
            specification.descriptor.semantic_kind(),
            Some(ComponentSemanticKind::Query)
        );
        assert_eq!(
            specification.implementation.name.as_ref(),
            crate::computation::v1::TEST_QUERY_IMPLEMENTATION
        );
        assert_eq!(
            snapshot.observed.components[&id].realization,
            RealizationState::Created
        );
        assert_eq!(
            snapshot.observed.components[&id].lifecycle,
            ComponentLifecycle::Running
        );
    }
    (core, query, source)
}

async fn insert(source: &ApplicationSourceHandle, id: &str, name: &str) {
    source
        .send(SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new("source", id),
                    labels: vec!["Person".into()].into(),
                    effective_from: 1_000,
                },
                properties: ElementPropertyMap::from(json!({ "name": name })),
            },
        })
        .await
        .unwrap();
}

async fn receive(
    receiver: &mut dyn crate::channels::ChangeReceiver<QueryResult>,
) -> Arc<QueryResult> {
    tokio::time::timeout(Duration::from_secs(5), receiver.recv())
        .await
        .expect("subscriber must make progress")
        .unwrap()
}

#[tokio::test]
async fn native_runtime_preserves_ordered_diffs_metadata_snapshots_and_outbox() {
    use std::collections::BTreeMap;

    fn normalized(
        result: &QueryResult,
        query_id: &crate::ComponentId,
        source_id: &crate::ComponentId,
    ) -> serde_json::Value {
        assert_eq!(&result.query_id, query_id);
        assert_eq!(
            result.metadata.get("input_origin"),
            Some(&input_origin(source_id))
        );
        let mut value = serde_json::to_value(result).unwrap();
        value["query_id"] = json!("<query-id>");
        value["metadata"]["input_origin"] = json!({"Stream": "<source-stream>"});
        value["timestamp"] = json!("<wall-clock>");
        if let Some(profile) = value
            .get_mut("profiling")
            .and_then(serde_json::Value::as_object_mut)
        {
            for (field, stamp) in profile {
                assert!(
                    field.ends_with("_ns"),
                    "unknown profiling field requires an explicit comparison policy: {field}"
                );
                if !stamp.is_null() {
                    assert!(stamp.is_u64(), "profiling clock must remain a timestamp");
                    *stamp = json!("<clock>");
                }
            }
        }
        value
    }

    fn person(id: &str, name: &str, time: u64) -> Element {
        Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("source", id),
                labels: vec!["Person".into()].into(),
                effective_from: time,
            },
            properties: ElementPropertyMap::from(json!({"name": name})),
        }
    }

    async fn trace() -> serde_json::Value {
        let (core, query, source) = pipeline("MATCH (n:Person) RETURN n.name AS name", 8).await;
        let query_id = assigned_id(&core, "query");
        let source_id = assigned_id(&core, "source");
        let mut output = query
            .subscribe(
                drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000365")
                    .expect("fixture UUID"),
            )
            .await
            .unwrap()
            .receiver;
        let changes = [
            SourceChange::Insert {
                element: person("one", "same", 1000),
            },
            SourceChange::Insert {
                element: person("two", "same", 1001),
            },
            SourceChange::Update {
                removed_properties: Default::default(),
                element: person("one", "changed", 1002),
            },
            SourceChange::Delete {
                metadata: person("two", "same", 1003).get_metadata().clone(),
            },
            SourceChange::Delete {
                metadata: person("one", "changed", 1004).get_metadata().clone(),
            },
        ];
        let mut emissions = Vec::new();
        let mut snapshots = Vec::new();
        let mut identities = Vec::new();
        for (index, change) in changes.into_iter().enumerate() {
            source.send(change).await.unwrap();
            let result = receive(output.as_mut()).await;
            assert_eq!(result.sequence, index as u64 + 1);
            assert_eq!(result.query_id, query_id);
            assert_eq!(result.results.len(), 1);
            if index < 2 {
                let ResultDiff::Add { row_signature, .. } = result.results[0] else {
                    panic!("inserting a matching row must produce Add");
                };
                identities.push(row_signature);
                if index == 1 {
                    assert_ne!(
                        identities[0], identities[1],
                        "equal values are distinct rows"
                    );
                }
            }
            let expected = match index {
                0 | 1 => ResultDiff::Add {
                    data: json!({"name": "same"}),
                    row_signature: identities[index],
                },
                2 => ResultDiff::Update {
                    data: json!({"name": "changed"}),
                    before: json!({"name": "same"}),
                    after: json!({"name": "changed"}),
                    grouping_keys: None,
                    row_signature: identities[0],
                },
                3 => ResultDiff::Delete {
                    data: json!({"name": "same"}),
                    row_signature: identities[1],
                },
                4 => ResultDiff::Delete {
                    data: json!({"name": "changed"}),
                    row_signature: identities[0],
                },
                _ => unreachable!(),
            };
            assert_eq!(result.results, vec![expected], "input {index}");
            assert_eq!(
                result.metadata,
                HashMap::from([
                    ("input_origin".into(), input_origin(&source_id),),
                    ("processed_by".into(), json!("drasi-core")),
                    ("result_count".into(), json!(1)),
                ])
            );
            let profile = result.profiling.as_ref().expect("query profiling");
            assert!(profile.query_receive_ns.is_some());
            assert!(profile.query_core_call_ns.is_some());
            assert!(profile.query_core_return_ns.is_some());
            assert!(profile.query_send_ns.is_some());
            emissions.push(normalized(&result, &query_id, &source_id));
            let snapshot = query.fetch_snapshot().await.unwrap();
            assert_eq!(snapshot.as_of_sequence, result.sequence);
            let rows: BTreeMap<_, _> = snapshot.stream_keyed().collect().await;
            let mut expected_rows = BTreeMap::new();
            if index < 4 {
                expected_rows.insert(
                    identities[0],
                    json!({"name": if index < 2 { "same" } else { "changed" }}),
                );
            }
            if (1..=2).contains(&index) {
                expected_rows.insert(identities[1], json!({"name": "same"}));
            }
            assert_eq!(rows, expected_rows, "snapshot after input {index}");
            snapshots.push(serde_json::to_value(rows).unwrap());
        }
        let outbox = query.fetch_outbox(0).await.unwrap();
        let replay: Vec<_> = outbox
            .results
            .iter()
            .map(|result| normalized(result, &query_id, &source_id))
            .collect();
        assert_eq!(replay, emissions);
        core.shutdown().await.unwrap();
        json!({"emissions": emissions, "snapshots": snapshots, "outbox": replay})
    }

    let first = trace().await;
    let rebuilt = trace().await;
    assert_eq!(rebuilt, first);
}

async fn bounded_fanout() {
    let (core, query, source) = pipeline("MATCH (n:Person) RETURN n.name AS name", 1).await;
    let query_id = assigned_id(&core, "query");
    let source_id = assigned_id(&core, "source");
    let mut slow = query
        .subscribe(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000366")
                .expect("fixture UUID"),
        )
        .await
        .unwrap()
        .receiver;
    let mut fast = query
        .subscribe(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000367")
                .expect("fixture UUID"),
        )
        .await
        .unwrap()
        .receiver;
    insert(&source, "1", "Alice").await;
    let first = receive(fast.as_mut()).await;
    insert(&source, "2", "Bob").await;
    let slow_first = receive(slow.as_mut()).await;
    let second = receive(fast.as_mut()).await;
    assert_eq!(first.sequence, 1);
    assert_eq!(second.sequence, 2);
    for result in [&first, &second] {
        assert_eq!(result.query_id, query_id);
        assert_eq!(result.results.len(), 1);
        assert_eq!(
            result.metadata,
            HashMap::from([
                ("input_origin".into(), input_origin(&source_id),),
                ("processed_by".into(), json!("drasi-core")),
                ("result_count".into(), json!(1)),
            ])
        );
        let profiling = result.profiling.as_ref().expect("query profiling");
        assert!(profiling.query_receive_ns.is_some());
        assert!(profiling.query_core_call_ns.is_some());
        assert!(profiling.query_core_return_ns.is_some());
        assert!(profiling.query_send_ns.is_some());
    }
    assert_eq!(
        serde_json::to_value(slow_first.as_ref()).unwrap(),
        serde_json::to_value(first.as_ref()).unwrap()
    );
    assert_eq!(
        serde_json::to_value(receive(slow.as_mut()).await.as_ref()).unwrap(),
        serde_json::to_value(second.as_ref()).unwrap()
    );
    core.shutdown().await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn bounded_fanout_preserves_complete_results_current_thread() {
    bounded_fanout().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bounded_fanout_preserves_complete_results_multi_thread() {
    bounded_fanout().await;
}

#[tokio::test]
async fn native_slow_subscriber_does_not_block_other_deliveries() {
    let (core, query, source) = pipeline("MATCH (n:Person) RETURN n.name AS name", 1).await;
    let mut slow = query
        .subscribe(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000366")
                .expect("fixture UUID"),
        )
        .await
        .unwrap()
        .receiver;
    let mut fast = query
        .subscribe(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000367")
                .expect("fixture UUID"),
        )
        .await
        .unwrap()
        .receiver;
    insert(&source, "1", "Alice").await;
    assert_eq!(receive(fast.as_mut()).await.sequence, 1);
    insert(&source, "2", "Bob").await;
    assert_eq!(receive(fast.as_mut()).await.sequence, 2);
    assert_eq!(receive(slow.as_mut()).await.sequence, 1);
    assert_eq!(receive(slow.as_mut()).await.sequence, 2);
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn scheduled_query_result_preserves_origin_metadata_and_snapshot() {
    let (core, query, source) = pipeline(
        "MATCH (n:Person) WHERE drasi.trueLater(true, 2000) RETURN n.name AS name",
        1,
    )
    .await;
    let mut receiver = query
        .subscribe(
            drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-000000000137")
                .expect("fixture UUID"),
        )
        .await
        .unwrap()
        .receiver;
    let earliest = chrono::Utc::now();
    insert(&source, "1", "Alice").await;
    let result = receive(receiver.as_mut()).await;
    assert_eq!(result.query_id, assigned_id(&core, "query"));
    assert_eq!(result.sequence, 1);
    assert_eq!(result.results.len(), 1);
    let ResultDiff::Add {
        data,
        row_signature,
    } = &result.results[0]
    else {
        panic!("expected the scheduled Add result");
    };
    assert_eq!(data, &json!({"name":"Alice"}));
    assert_eq!(
        result.metadata,
        HashMap::from([
            (
                "input_origin".into(),
                json!(crate::computation::v1::QueryInputOrigin::Scheduled(
                    ElementReference::new("source", "1")
                )),
            ),
            ("processed_by".into(), json!("drasi-core")),
            ("result_count".into(), json!(1)),
        ])
    );
    let profile = result.profiling.as_ref().expect("future result profiling");
    assert!(profile.source_receive_ns.is_some());
    assert_eq!(
        profile,
        &crate::profiling::ProfilingMetadata {
            source_receive_ns: profile.source_receive_ns,
            ..Default::default()
        }
    );
    assert!(result.timestamp >= earliest);
    assert!(result.timestamp <= chrono::Utc::now());
    let snapshot = query.fetch_snapshot().await.unwrap();
    assert_eq!(snapshot.as_of_sequence, 1);
    assert_eq!(
        snapshot.stream_keyed().collect::<Vec<_>>().await,
        vec![(*row_signature, data.clone())]
    );
    let outbox = query.fetch_outbox(0).await.unwrap();
    assert_eq!(
        serde_json::to_value(&outbox.results).unwrap(),
        serde_json::to_value(vec![result.as_ref()]).unwrap()
    );
    core.shutdown().await.unwrap();
}

#[tokio::test]
async fn partially_started_native_instance_can_stop_its_successful_components() {
    use crate::computation::v1::{
        ComponentBatch, ComponentDescriptor, ComputationComponent, EnvelopeSource,
        GraphChangeCodec, LifecyclePolicy, OutputEnvelope, PipeRequirements, PortDescriptor,
        PortDirection, PortId, StreamId,
    };
    struct FailingSource(ComponentDescriptor);
    #[async_trait::async_trait]
    impl ComputationComponent for FailingSource {
        fn description(&self) -> crate::computation::v1::ComponentDescription {
            crate::computation::v1::ComponentDescription::undeclared()
        }
        fn descriptor(&self) -> &ComponentDescriptor {
            &self.0
        }
        async fn start(
            &mut self,
            _context: &crate::computation::v1::StartContext,
        ) -> anyhow::Result<()> {
            anyhow::bail!("injected failure")
        }
        crate::passive_component_lifecycle!(@hook initialize, InitializeContext);
        crate::passive_component_lifecycle!(@hook pause, PauseContext);
        crate::passive_component_lifecycle!(@hook resume, ResumeContext);
        crate::passive_component_lifecycle!(@hook stop, StopContext);
        crate::passive_component_lifecycle!(@hook dispose, DisposeContext);
    }
    #[async_trait::async_trait]
    impl EnvelopeSource for FailingSource {
        async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
            std::future::pending().await
        }
    }
    let id = drasi_core_types::ComponentId::generate();
    let port = PortId::try_new("out").expect("source port");
    let descriptor = ComponentDescriptor::try_new(
        id.clone(),
        vec![PortDescriptor::new(
            port.clone(),
            PortDirection::Output,
            GraphChangeCodec::schema().descriptor().clone(),
            PipeRequirements::default(),
        )],
    )
    .expect("source descriptor")
    .with_semantic_kind(crate::computation::v1::ComponentSemanticKind::Source);
    let bad = ComponentBatch::builder()
        .lifecycle_policy(id.clone(), LifecyclePolicy { auto_start: true })
        .source(
            drasi_core_types::ComponentName::try_new("bad").expect("fixture component name"),
            Box::new(FailingSource(descriptor)),
        )
        .bind_stream(
            crate::computation::v1::Endpoint::new(id.clone(), port),
            StreamId::try_new(format!("{id}/out")).expect("source stream"),
        )
        .build()
        .expect("failing source batch");
    let (builder, _good) = DrasiLib::builder()
        .with_query_factory(crate::computation::v1::test_query_factory())
        .with_components(bad)
        .with_application_source("good");
    let core = builder
        .with_query(
            crate::Query::cypher(
                drasi_core_types::ComponentName::try_new("query").expect("fixture component name"),
            )
            .query("MATCH (n:Person) RETURN n.name AS name")
            .from_input_by_name(
                drasi_core_types::ComponentName::try_new("good").expect("fixture component name"),
            )
            .enable_bootstrap(false)
            .build()
            .unwrap(),
        )
        .build()
        .await
        .unwrap();
    let mut events = core.subscribe_all_component_events();
    assert!(core.start().await.is_err());
    crate::test_helpers::wait_for_component_status_by_name(
        &mut events,
        &core.component_graph(),
        &crate::ComponentName::try_new("query").expect("fixture component name"),
        ComponentStatus::Running,
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(
        core.get_source_status_by_name(
            &drasi_core_types::ComponentName::try_new("good").expect("fixture component name")
        )
        .await
        .unwrap(),
        ComponentStatus::Running
    );
    assert!(core.is_running().await);
    core.stop().await.unwrap();
    assert_eq!(
        core.get_source_status_by_name(
            &drasi_core_types::ComponentName::try_new("good").expect("fixture component name")
        )
        .await
        .unwrap(),
        ComponentStatus::Stopped
    );
    assert_eq!(
        core.get_query_status_by_name(
            &drasi_core_types::ComponentName::try_new("query").expect("fixture component name")
        )
        .await
        .unwrap(),
        ComponentStatus::Stopped
    );
    core.shutdown().await.unwrap();
}
