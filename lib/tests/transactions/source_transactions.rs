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
use bytes::Bytes;
use drasi_core::{
    graph::{InMemoryStateStore, StateStore},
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
use drasi_lib::graph::*;
use drasi_state_store_rocksdb::{
    provider::RocksDbGraphStateStore, RocksDbMemoryBudget, RocksIndexOptions,
};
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

fn provider(path: &Path) -> Arc<dyn StateStore> {
    Arc::new(RocksDbGraphStateStore::new(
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
        language: GraphQueryLanguage::Cypher,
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
impl Source for GatedFeed {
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
        .execution(execution)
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

fn names(snapshot: &plugin_query::Results) -> Vec<String> {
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
    let reaction = fixture_support::component_id(101);
    let results = Arc::new(Mutex::new(Vec::new()));
    let (release, gate) = tokio::sync::oneshot::channel();
    let builder = plugin_query::add(
        Graph::builder("source-transactions")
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
        bindings,
    )
    .expect("plugin query")
    .reaction(
        ComponentName::try_new("reaction").unwrap(),
        Box::new(TestReaction {
            descriptor: ComponentDescriptor::try_new(
                reaction.clone(),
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
        EdgeDefinition::new(endpoint(query.clone(), "out"), endpoint(reaction, "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    );
    let published = results.clone();
    let (failure, before, after) = graph_run::observe_stoppable(builder, move |control| {
        Box::pin(async move {
            let read = |timeout| {
                let control = control.clone();
                let query = query.clone();
                async move {
                    plugin_query::snapshot_within(&control, &query, timeout)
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
                // The reaction can record an output before the query durably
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
    let plain = run(
        bindings(directory.path(), &QueryExecutionSettings::default()),
        &schema,
        Vec::new(),
        never(),
    )
    .await;
    let failure = plain.failure.expect("group mode cannot silently change");
    assert!(failure.contains("configuration"), "{failure}");
}

#[tokio::test]
async fn transaction_mode_rejects_non_atomic_resources_and_unframed_input() {
    let directory = tempfile::tempdir().expect("directory");
    let unsuitable: [&dyn Fn() -> plugin_query::Bindings; 2] = [
        &|| bindings(directory.path(), &execution(2)).provider(Arc::new(InMemoryStateStore)),
        &|| bindings(directory.path(), &execution(2)).publication(QueryPublicationMode::NonAtomic),
    ];
    for resources in unsuitable {
        let rejected = plugin_query::specification(&definition(), &resources()).is_err()
            || plugin_query::add(
                Graph::builder("source-transactions"),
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
    .expect("plain batch");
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
    .expect("plain batch");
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
    let config = drasi_lib::builder::QueryConfigBuilder::cypher(
        drasi_lib::config::ComponentName::try_new("query").expect("query name"),
    )
    .query(definition().query)
    .with_input_pipeline_by_id(fixture_support::component_id(77), vec!["waiting".into()])
    .with_middleware(SourceMiddlewareConfig::new(
        "wait",
        "waiting",
        Default::default(),
    ))
    .build()
    .with_assigned_id(definition().id);
    let mut settings =
        QueryExecutionSettings::from_configuration(&config).expect("execution settings");
    settings.source_transactions = Some(limits(1, 25));
    let event = envelope(1, vec![change("one", "one", false, 1000)]);
    let factory = drasi_host_sdk::plugins::PluginLibrary::from_definition(
        drasi_continuous_model_query::plugin_with_middleware_registry(registry)
            .expect("query plugin definition"),
    )
    .expect("query plugin ABI")
    .query_factory()
    .expect("query factory");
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

struct TestReaction {
    descriptor: ComponentDescriptor,
    results: Arc<Mutex<Vec<ChangeEnvelope>>>,
}

#[async_trait]
impl Component for TestReaction {
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl Reaction for TestReaction {
    fn completion(&self) -> ReactionCompletion {
        ReactionCompletion::Handled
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
