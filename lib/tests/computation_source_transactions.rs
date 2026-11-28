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
#![cfg(feature = "computation-rocksdb-tests")]

#[path = "support/mod.rs"]
mod fixture_support;
#[path = "query_support/mod.rs"]
mod query_support;

use async_trait::async_trait;
use bytes::Bytes;
use drasi_core::{
    computation::{ComputationIndexProvider, InMemoryComputationProvider},
    interface::{
        ElementIndex, MiddlewareError, MiddlewareSetupError, SourceMiddleware,
        SourceMiddlewareFactory,
    },
    middleware::MiddlewareTypeRegistry,
    models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
        SourceMiddlewareConfig,
    },
};
use drasi_index_rocksdb::{
    computation::RocksDbComputationProvider, RocksDbMemoryBudget, RocksIndexOptions,
};
use drasi_lib::computation::v1::*;
use std::{
    collections::VecDeque,
    num::{NonZeroU64, NonZeroUsize},
    path::Path,
    result::Result,
    sync::{Arc, Mutex},
    time::Duration,
};

fn limits(count: usize, millis: u64) -> SourceTransactionLimits {
    SourceTransactionLimits {
        max_changes: NonZeroUsize::new(count).expect("count"),
        max_bytes: NonZeroUsize::new(65536).expect("bytes"),
        max_duration_ms: NonZeroU64::new(millis).expect("deadline"),
    }
}

fn execution(count: usize) -> QueryExecutionSettings {
    QueryExecutionSettings {
        source_transactions: Some(limits(count, 5000)),
        ..Default::default()
    }
}

fn provider(path: &Path) -> Arc<dyn ComputationIndexProvider> {
    Arc::new(RocksDbComputationProvider::new(
        path,
        RocksIndexOptions::new(
            false,
            false,
            RocksDbMemoryBudget::from_total_budget_bytes(32 << 20).expect("memory"),
        ),
    ))
}

fn definition() -> ContinuousQueryDefinition {
    ContinuousQueryDefinition {
        graph_id: "source-transactions".into(),
        id: fixture_support::component_id(46),
        query: "MATCH (n:Person) RETURN n.name AS name".into(),
        language: ComputationQueryLanguage::Cypher,
        output_stream: StreamId::try_new("query-output").expect("stream"),
        outbox_capacity: NonZeroUsize::new(8).expect("capacity"),
    }
}

fn change(id: &str, name: &str, update: bool, time: u64) -> SourceChange {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new(fixture_support::component_id(77).as_str(), id),
            labels: Arc::from([Arc::from("Person")]),
            effective_from: time,
        },
        properties: ElementPropertyMap::from(serde_json::json!({"name": name})),
    };
    if update {
        SourceChange::update(element)
    } else {
        SourceChange::Insert { element }
    }
}

fn envelope(sequence: u64, changes: Vec<SourceChange>) -> ChangeEnvelope {
    let mut builder =
        SourceTransactionBuilder::new(&fixture_support::component_id(77), limits(16, 5000))
            .expect("assembly");
    for change in changes {
        builder.push(change).expect("admission");
    }
    builder
        .commit(
            Bytes::copy_from_slice(&sequence.to_be_bytes()),
            Bytes::copy_from_slice(&sequence.to_be_bytes()),
        )
        .expect("commit frame")
        .into_envelope(
            StreamId::try_new("source-output").expect("stream"),
            sequence,
            chrono::DateTime::from_timestamp_millis(1000).expect("timestamp"),
        )
        .expect("envelope")
}

fn source_id() -> ComponentId {
    fixture_support::component_id(77)
}

/// Emits its events once released, then stays open.
struct GatedFeed {
    descriptor: ComponentDescriptor,
    release: Option<tokio::sync::oneshot::Receiver<()>>,
    events: VecDeque<ChangeEnvelope>,
}
#[async_trait]
impl ComputationComponent for GatedFeed {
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

/// The query's execution settings and bound resources for one graph run.
fn bindings(path: &Path, execution: &QueryExecutionSettings) -> plugin_query::Bindings {
    plugin_query::Bindings::default()
        .provider(provider(path))
        .set(
            "execution",
            serde_json::to_value(execution).expect("execution settings"),
        )
}

/// What one graph run of the plugin query observed.
struct Run {
    failure: Option<String>,
    outputs: Vec<ChangeEnvelope>,
    /// Row names before the inputs were released.
    before: Option<Vec<String>>,
    /// Row names once the run was done.
    after: Option<Vec<String>>,
}

fn names(snapshot: &QueryResultSnapshot) -> Vec<String> {
    let mut rows = snapshot
        .rows
        .values()
        .map(|record| {
            let row = QueryChangeCodec::decode_row(record).expect("row");
            let name = &QueryChangeCodec::row_values_to_json(&row.values)["name"];
            name.as_str()
                .map_or_else(|| name.to_string(), str::to_owned)
        })
        .collect::<Vec<_>>();
    rows.sort();
    rows
}

/// Run the plugin query over `inputs` (emitted by source component 77 with
/// `schema`) until it fails or `done` holds for its published outputs.
async fn run(
    bindings: plugin_query::Bindings,
    schema: &Schema,
    inputs: Vec<ChangeEnvelope>,
    done: impl Fn(&[ChangeEnvelope]) -> bool + Send + Sync + 'static,
) -> Run {
    let query = definition().id;
    let sink = fixture_support::component_id(101);
    let catalog = QueryResultsCatalog::new("source-transactions").unwrap();
    let results = Arc::new(Mutex::new(Vec::new()));
    let (release, gate) = tokio::sync::oneshot::channel();
    let builder = plugin_query::add(
        ComputationGraph::builder("source-transactions")
            .source(
                ComponentName::try_new("source").unwrap(),
                Box::new(GatedFeed {
                    descriptor: ComponentDescriptor::try_new(
                        source_id(),
                        vec![PortDescriptor::new(
                            PortId::try_new("out").unwrap(),
                            PortDirection::Output,
                            schema.descriptor().clone(),
                            PipeRequirements::default(),
                        )],
                    )
                    .unwrap(),
                    release: Some(gate),
                    events: inputs.into(),
                }),
            )
            .bind_stream(
                endpoint(source_id(), "out"),
                StreamId::try_new("source-output").unwrap(),
            ),
        ComponentName::try_new("query").unwrap(),
        &definition(),
        bindings.catalog(catalog.clone()),
    )
    .expect("plugin query")
    .sink(
        ComponentName::try_new("sink").unwrap(),
        Box::new(Sink {
            descriptor: ComponentDescriptor::try_new(
                sink.clone(),
                vec![PortDescriptor::new(
                    PortId::try_new("in").unwrap(),
                    PortDirection::Input,
                    QueryChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )
            .unwrap(),
            results: results.clone(),
        }),
    )
    .connect(
        EdgeDefinition::new(endpoint(source_id(), "out"), endpoint(query.clone(), "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .connect(
        EdgeDefinition::new(endpoint(query.clone(), "out"), endpoint(sink, "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    );
    let published = results.clone();
    let (failure, before, after) = graph_run::observe(builder, move |control| {
        Box::pin(async move {
            let read = |timeout| {
                let catalog = catalog.clone();
                let query = query.clone();
                async move {
                    catalog
                        .snapshot(&query, timeout)
                        .await
                        .ok()
                        .map(|snapshot| names(&snapshot))
                }
            };
            let before = tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    if graph_run::failure(&control, &query).is_some() {
                        return None;
                    }
                    if let Some(names) = read(Duration::from_millis(50)).await {
                        return Some(names);
                    }
                }
            })
            .await
            .expect("query neither started nor failed");
            let _ = release.send(());
            let failure = tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    if let Some(failure) = graph_run::failure(&control, &query) {
                        return Some(failure);
                    }
                    if done(&published.lock().unwrap()) {
                        return None;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("query neither published nor failed");
            let after = read(Duration::from_millis(500)).await;
            if failure.is_none() {
                // The sink can record an output before the query durably
                // confirms its handoff; a cancellation in that window replays
                // the output on the next run. Stop first so later runs see
                // only confirmed history.
                graph_run::stop(&control).await;
            }
            (failure, before, after)
        })
    })
    .await;
    let outputs = results.lock().unwrap().clone();
    Run {
        failure,
        outputs,
        before,
        after,
    }
}

fn count(expected: usize) -> impl Fn(&[ChangeEnvelope]) -> bool + Send + Sync + 'static {
    move |outputs| outputs.len() >= expected
}

fn never() -> impl Fn(&[ChangeEnvelope]) -> bool + Send + Sync + 'static {
    |_| false
}

#[tokio::test]
async fn increasing_transaction_limit_resumes_without_losing_committed_state_or_acknowledging_rejected_input(
) {
    let directory = tempfile::tempdir().expect("directory");
    let schema = SourceTransactionCodec::schema();
    let first = envelope(1, vec![change("one", "initial", false, 1000)]);
    let second = envelope(
        2,
        vec![change("one", "final", true, 1100), change("two", "second", false, 1200)],
    );
    let third = envelope(3, vec![change("three", "third", false, 1300)]);
    let rejected = run(
        bindings(directory.path(), &execution(1)),
        &schema,
        vec![first.clone(), second.clone()],
        never(),
    )
    .await;
    let failure = rejected.failure.expect("limit must reject");
    assert!(failure.contains("limit"), "{failure}");
    assert_eq!(rejected.outputs.len(), 1);
    // The increase is not a semantic reset: the committed group is retained
    // and deduplicated, and the rejected group is retried whole.
    let retried = run(
        bindings(directory.path(), &execution(2)),
        &schema,
        vec![first, second.clone()],
        count(1),
    )
    .await;
    assert_eq!(retried.failure, None);
    assert_eq!(retried.before.as_deref(), Some(&["initial".to_owned()][..]));
    assert_eq!(retried.outputs.len(), 1, "already committed group replayed");
    assert_eq!(retried.outputs[0].changes().operations().len(), 2);
    assert!(retried.outputs[0]
        .annotations()
        .entries()
        .any(|entry| entry.key() == "drasi.source-transaction.v1"));
    assert_eq!(
        retried.after.as_deref(),
        Some(&["final".to_owned(), "second".to_owned()][..])
    );
    let duplicate = run(
        bindings(directory.path(), &execution(2)),
        &schema,
        vec![second, third],
        count(1),
    )
    .await;
    assert_eq!(duplicate.failure, None);
    assert_eq!(duplicate.outputs.len(), 1, "whole-group duplicate");
    assert_eq!(
        duplicate.after.as_deref(),
        Some(&["final".to_owned(), "second".to_owned(), "third".to_owned()][..]),
        "only the new group is published"
    );
    let [ChangeOperation::Added { after, .. }] = duplicate.outputs[0].changes().operations() else {
        panic!("only the new group is published: {:?}", duplicate.outputs);
    };
    assert_eq!(
        QueryChangeCodec::row_values_to_json(&QueryChangeCodec::decode_row(after).unwrap().values),
        serde_json::json!({"name": "third"})
    );
    let ordinary = run(
        bindings(directory.path(), &QueryExecutionSettings::default()),
        &schema,
        Vec::new(),
        never(),
    )
    .await;
    let failure = ordinary.failure.expect("group mode cannot silently change");
    assert!(failure.contains("configuration"), "{failure}");
}

#[tokio::test]
async fn transaction_mode_rejects_non_atomic_resources_and_unframed_input() {
    let directory = tempfile::tempdir().expect("directory");
    let unsuitable: [&dyn Fn() -> plugin_query::Bindings; 2] = [
        &|| {
            bindings(directory.path(), &execution(2))
                .provider(Arc::new(InMemoryComputationProvider))
        },
        &|| bindings(directory.path(), &execution(2)).publication(QueryPublicationMode::NonAtomic),
    ];
    for resources in unsuitable {
        let rejected = plugin_query::specification(&definition(), &resources()).is_err()
            || plugin_query::add(
                ComputationGraph::builder("source-transactions"),
                ComponentName::try_new("query").unwrap(),
                &definition(),
                resources(),
            )
            .and_then(|builder| Ok(builder.build()?))
            .is_err()
            || run(
                resources(),
                &SourceTransactionCodec::schema(),
                Vec::new(),
                never(),
            )
            .await
            .failure
            .is_some();
        assert!(rejected, "transaction mode accepted unsuitable resources");
    }
    // The standard graph schema carries no transaction mode: atomic handling is
    // explicit configuration, and unmarked input fails at admission instead.
    let specification =
        plugin_query::specification(&definition(), &bindings(directory.path(), &execution(2)))
            .expect("transaction query");
    assert_eq!(
        specification.descriptor,
        plugin_query::specification(
            &definition(),
            &bindings(directory.path(), &QueryExecutionSettings::default()),
        )
        .expect("event query")
        .descriptor
    );
    assert!(specification
        .descriptor
        .ports()
        .iter()
        .all(|port| { port.schema() == GraphChangeCodec::schema().descriptor() }));
    let raw = GraphChangeCodec::encode_changes(
        &[change("one", "one", false, 1000), change("two", "two", false, 1100)],
        StreamId::try_new("source-output").expect("stream"),
        1,
        None,
    )
    .expect("ordinary batch");
    let unframed = run(
        bindings(directory.path(), &execution(2)),
        &GraphChangeCodec::schema(),
        vec![raw],
        never(),
    )
    .await;
    assert!(
        unframed.failure.is_some(),
        "a vector is not proof of a source commit"
    );
    assert!(unframed.outputs.is_empty());

    // A marker inherited by a transformed change set is not completeness either.
    let complete = envelope(
        2,
        vec![change("one", "one", false, 1000), change("two", "two", false, 1100)],
    );
    let transformed = GraphChangeCodec::derive_changes(
        &complete,
        &GraphChangeCodec::decode_changes(&complete).expect("changes"),
        StreamId::try_new("source-output").expect("stream"),
        1,
    )
    .expect("derived");
    let derived = run(
        bindings(directory.path(), &execution(2)),
        &GraphChangeCodec::schema(),
        vec![transformed],
        never(),
    )
    .await;
    assert!(derived.failure.is_some());
    assert!(derived.outputs.is_empty());
    let untouched = run(
        bindings(directory.path(), &execution(2)),
        &SourceTransactionCodec::schema(),
        Vec::new(),
        |_| true,
    )
    .await;
    assert_eq!(untouched.before, Some(Vec::new()));
}

struct WaitFactory(Arc<tokio::sync::Notify>);
struct Wait(Arc<tokio::sync::Notify>);

impl SourceMiddlewareFactory for WaitFactory {
    fn name(&self) -> String {
        "wait".into()
    }
    fn create(
        &self,
        _: &SourceMiddlewareConfig,
    ) -> Result<Arc<dyn SourceMiddleware>, MiddlewareSetupError> {
        Ok(Arc::new(Wait(self.0.clone())))
    }
}

#[async_trait]
impl SourceMiddleware for Wait {
    async fn process(
        &self,
        change: SourceChange,
        _: &dyn ElementIndex,
    ) -> Result<Vec<SourceChange>, MiddlewareError> {
        self.0.notified().await;
        Ok(vec![change])
    }
}

#[tokio::test]
async fn event_mode_keeps_per_event_results_while_transaction_mode_publishes_the_net_result() {
    let changes = || {
        vec![
            change("one", "first", false, 1000),
            change("one", "middle", true, 1100),
            change("one", "last", true, 1200),
        ]
    };
    let operations = |outputs: &[ChangeEnvelope]| {
        outputs
            .iter()
            .map(|output| output.changes().operations().len())
            .sum::<usize>()
    };

    let atomic_directory = tempfile::tempdir().expect("directory");
    let atomic = run(
        bindings(atomic_directory.path(), &execution(3)),
        &SourceTransactionCodec::schema(),
        vec![envelope(1, changes())],
        count(1),
    )
    .await;
    assert_eq!(atomic.failure, None);
    assert_eq!(operations(&atomic.outputs), 1, "one net result change");
    assert_eq!(atomic.after.as_deref(), Some(&["last".to_owned()][..]));

    // The identical standard records without a marker, in ordinary event mode,
    // keep each event's own result change.
    let event_directory = tempfile::tempdir().expect("directory");
    let batch = GraphChangeCodec::encode_changes(
        &changes(),
        StreamId::try_new("source-output").expect("stream"),
        1,
        Some(chrono::DateTime::from_timestamp_millis(1000).expect("timestamp")),
    )
    .expect("ordinary batch");
    let each = run(
        bindings(event_directory.path(), &QueryExecutionSettings::default()),
        &GraphChangeCodec::schema(),
        vec![batch],
        move |outputs| operations(outputs) >= 3,
    )
    .await;
    assert_eq!(each.failure, None);
    assert_eq!(operations(&each.outputs), 3, "an add and two updates");
    assert_eq!(each.after.as_deref(), Some(&["last".to_owned()][..]));
}

#[tokio::test]
async fn transaction_applies_removal_replacement_and_updates_in_commit_order() {
    let directory = tempfile::tempdir().expect("directory");
    let person = |time: u64, properties: serde_json::Value| Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new(fixture_support::component_id(77).as_str(), "one"),
            labels: Arc::from([Arc::from("Person")]),
            effective_from: time,
        },
        properties: ElementPropertyMap::from(properties),
    };
    let remove_name = |time| {
        SourceChange::update_with_removals(
            person(time, serde_json::json!({})),
            ["name".to_string()].into(),
        )
        .expect("removal")
    };
    let steps = [
        (
            vec![change("one", "a", false, 1000)],
            serde_json::json!("a"),
        ),
        (vec![remove_name(1100)], serde_json::Value::Null),
        // A replacement drops everything it omits, then a later update sets again.
        (
            vec![
                SourceChange::replace(person(1200, serde_json::json!({"name": "c"}))),
                SourceChange::update(person(1300, serde_json::json!({"other": 1}))),
            ],
            serde_json::json!("c"),
        ),
        // The last change in the group wins: set, then remove.
        (
            vec![change("one", "d", true, 1400), remove_name(1500)],
            serde_json::Value::Null,
        ),
        // Remove, then set again.
        (
            vec![remove_name(1600), change("one", "e", true, 1700)],
            serde_json::json!("e"),
        ),
        (
            vec![SourceChange::replace(person(1800, serde_json::json!({"other": 2})))],
            serde_json::Value::Null,
        ),
    ];
    let (inputs, expected): (Vec<_>, Vec<_>) = steps
        .into_iter()
        .enumerate()
        .map(|(index, (changes, expected))| (envelope(index as u64 + 1, changes), expected))
        .unzip();
    let committed = run(
        bindings(directory.path(), &execution(4)),
        &SourceTransactionCodec::schema(),
        inputs,
        count(expected.len()),
    )
    .await;
    assert_eq!(committed.failure, None);
    // Each transaction publishes the row's value after the whole group.
    let values = committed
        .outputs
        .iter()
        .map(|output| {
            let [ChangeOperation::Added { after, .. } | ChangeOperation::Updated { after, .. }] =
                output.changes().operations()
            else {
                panic!("one row change per transaction: {output:?}");
            };
            let row = QueryChangeCodec::decode_row(after).expect("row");
            QueryChangeCodec::row_values_to_json(&row.values)["name"].clone()
        })
        .collect::<Vec<_>>();
    assert_eq!(values, expected);
}

#[tokio::test]
async fn transaction_deadline_fences_cancelled_evaluation_and_retry_uses_the_whole_group() {
    let directory = tempfile::tempdir().expect("directory");
    let gate = Arc::new(tokio::sync::Notify::new());
    let mut registry = MiddlewareTypeRegistry::new();
    registry.register(Arc::new(WaitFactory(gate.clone())));
    let registry = Arc::new(registry);
    let config = drasi_lib::Query::cypher(
        drasi_lib::config::ComponentName::try_new("query").expect("query name"),
    )
    .query(definition().query)
    .from_input_with_pipeline_by_id(fixture_support::component_id(77), vec!["waiting".into()])
    .with_middleware(SourceMiddlewareConfig::new(
        "wait",
        "waiting",
        Default::default(),
    ))
    .build()
    .expect("query configuration")
    .with_assigned_id(definition().id);
    let mut settings =
        QueryExecutionSettings::from_configuration(&config).expect("execution settings");
    settings.source_transactions = Some(limits(1, 25));
    let event = envelope(1, vec![change("one", "one", false, 1000)]);
    let factory = drasi_host_sdk::computation::NativePlugin::from_definition(
        drasi_computation_transformer_query::plugin_with_middleware_registry(registry)
            .expect("query plugin definition"),
    )
    .expect("query plugin ABI")
    .query_factory()
    .expect("query authoring factory");
    let cancelled = run(
        bindings(directory.path(), &settings).factory(factory.clone()),
        &SourceTransactionCodec::schema(),
        vec![event.clone()],
        never(),
    )
    .await;
    let failure = cancelled.failure.expect("middleware deadline");
    assert!(failure.contains("deadline"), "{failure}");
    assert!(cancelled.outputs.is_empty());
    settings.source_transactions = Some(limits(1, 5000));
    gate.notify_one();
    let retried = run(
        bindings(directory.path(), &settings).factory(factory),
        &SourceTransactionCodec::schema(),
        vec![event],
        count(1),
    )
    .await;
    assert_eq!(
        retried.failure, None,
        "recover unchanged semantic configuration"
    );
    assert_eq!(retried.before.as_deref(), Some(&[][..]));
    assert_eq!(retried.outputs.len(), 1, "whole-group retry");
    assert_eq!(retried.after.as_deref(), Some(&["one".to_owned()][..]));
}

#[tokio::test]
async fn transaction_replay_advances_transport_without_reapplying_committed_logical_input() {
    let directory = tempfile::tempdir().unwrap();
    let progress = Arc::new(
        QuerySourceProgress::new("source-transactions", fixture_support::component_id(46)).unwrap(),
    );
    let checkpoints = progress.clone();
    let replay = |transport| {
        let mut assembly =
            SourceTransactionBuilder::new(&fixture_support::component_id(77), limits(2, 5000))
                .unwrap();
        assembly.push(change("one", "final", false, 1000)).unwrap();
        assembly
            .commit(
                Bytes::from_static(b"transaction"),
                Bytes::from_static(b"position"),
            )
            .unwrap()
            .into_replay_envelope(
                StreamId::try_new("source-output").unwrap(),
                42,
                transport,
                chrono::DateTime::from_timestamp_millis(1000).unwrap(),
            )
            .unwrap()
    };
    let first = run(
        bindings(directory.path(), &execution(2)).progress(progress.clone()),
        &SourceTransactionCodec::schema(),
        vec![replay(1), replay(2)],
        move |_| {
            checkpoints
                .snapshot()
                .transport_sequences
                .get(&StreamId::try_new("source-output").unwrap())
                .is_some_and(|sequence| *sequence == 2)
        },
    )
    .await;
    assert_eq!(first.failure, None);
    assert_eq!(first.outputs.len(), 1);
    assert_eq!(first.after.as_deref(), Some(&["final".to_owned()][..]));
    assert_eq!(
        progress.snapshot().checkpoints[&SourceProgressKey::Source(source_id())].sequence,
        42
    );
    let progress = Arc::new(
        QuerySourceProgress::new("source-transactions", fixture_support::component_id(46)).unwrap(),
    );
    let checkpoints = progress.clone();
    let reopened = run(
        bindings(directory.path(), &execution(2)).progress(progress.clone()),
        &SourceTransactionCodec::schema(),
        vec![replay(3)],
        move |_| {
            checkpoints
                .snapshot()
                .transport_sequences
                .get(&StreamId::try_new("source-output").unwrap())
                .is_some_and(|sequence| *sequence == 3)
        },
    )
    .await;
    assert_eq!(reopened.failure, None);
    assert!(reopened.outputs.is_empty());
    assert_eq!(reopened.after.as_deref(), Some(&["final".to_owned()][..]));
}

struct Sink {
    descriptor: ComponentDescriptor,
    results: Arc<Mutex<Vec<ChangeEnvelope>>>,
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
        self.results.lock().expect("results").push(input.envelope);
        Ok(())
    }
}

fn endpoint(id: ComponentId, port: &str) -> Endpoint {
    Endpoint::new(id, PortId::try_new(port).expect("port"))
}

#[tokio::test]
async fn actual_graph_delivers_one_final_update_through_typed_transaction_and_result_pipes() {
    let directory = tempfile::tempdir().expect("directory");
    let delivered = run(
        bindings(directory.path(), &execution(3)),
        &SourceTransactionCodec::schema(),
        vec![envelope(
            1,
            vec![
                change("one", "first", false, 1000),
                change("one", "middle", true, 1100),
                change("one", "last", true, 1200),
            ],
        )],
        count(1),
    )
    .await;
    assert_eq!(delivered.failure, None);
    let outputs = delivered.outputs;
    assert_eq!(outputs.len(), 1);
    let [ChangeOperation::Added { after, .. }] = outputs[0].changes().operations() else {
        panic!("one final addition");
    };
    let row = QueryChangeCodec::decode_row(after).unwrap();
    assert_eq!(
        QueryChangeCodec::row_values_to_json(&row.values),
        serde_json::json!({"name": "last"})
    );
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

    /// Run `builder` until `observe` finishes, then cancel it. A run whose
    /// components were all stopped gracefully ends by itself.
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
        assert!(
            matches!(result, Ok(()) | Err(GraphError::Cancelled)),
            "{result:?}"
        );
        observed
    }

    /// Stop every component gracefully, so processing that already handed
    /// off output also commits its delivery confirmation.
    pub async fn stop(control: &GraphControl) {
        let revision = control.desired_snapshot().revision;
        let report = control
            .stop_components(revision, GraphSelection::All)
            .await
            .expect("stop");
        assert_eq!(report.summary, OperationSummary::Completed, "{report:?}");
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
