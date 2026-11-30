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
use fixture_support::graph_run;
#[path = "query_support/mod.rs"]
mod query_support;
use query_support::plugin_query;

use async_trait::async_trait;
use drasi_core::{
    computation::InMemoryComputationProvider,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_lib::computation::v1::*;
use std::{
    collections::VecDeque,
    num::NonZeroUsize,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

struct Bootstrap {
    calls: Arc<AtomicUsize>,
    fail: bool,
}

struct InvalidWatermarks {
    duplicate: bool,
}

#[async_trait]
impl ComputationBootstrapProvider for InvalidWatermarks {
    async fn snapshot(&self) -> anyhow::Result<ComputationBootstrapSnapshot> {
        let watermark = || BootstrapWatermark {
            producer: None,
            stream: StreamId::try_new("source/out").expect("stream"),
            source_id: None,
            sequence: 1,
            position: if self.duplicate {
                None
            } else {
                Some(bytes::Bytes::from(vec![
                    0;
                    drasi_contracts::MAX_SOURCE_POSITION_BYTES
                        + 1
                ]))
            },
        };
        Ok(ComputationBootstrapSnapshot {
            changes: Box::pin(futures::stream::once(async {
                panic!("invalid watermark must be rejected before reading snapshot changes")
            })),
            watermarks: if self.duplicate {
                vec![watermark(), watermark()]
            } else {
                vec![watermark()]
            },
        })
    }
}

fn envelope(sequence: u64, name: &str, update: bool) -> ChangeEnvelope {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("people", "one"),
            labels: Arc::from([Arc::from("Person")]),
            effective_from: 1000 + sequence,
        },
        properties: ElementPropertyMap::from(serde_json::json!({ "name": name })),
    };
    GraphChangeCodec::encode_change(
        if update {
            SourceChange::update(element)
        } else {
            SourceChange::Insert { element }
        },
        StreamId::try_new("source/out").expect("stream"),
        sequence,
        None,
    )
    .expect("graph envelope")
}

#[async_trait]
impl ComputationBootstrapProvider for Bootstrap {
    async fn snapshot(&self) -> anyhow::Result<ComputationBootstrapSnapshot> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut changes = vec![Ok(envelope(1, "Alice", false))];
        if self.fail {
            changes.push(Err(anyhow::anyhow!("interrupted snapshot")));
        }
        Ok(ComputationBootstrapSnapshot {
            changes: Box::pin(futures::stream::iter(changes)),
            watermarks: vec![BootstrapWatermark {
                producer: None,
                stream: StreamId::try_new("source/out").expect("stream"),
                source_id: None,
                sequence: 1,
                position: None,
            }],
        })
    }
}

fn definition(query: &str) -> ContinuousQueryDefinition {
    ContinuousQueryDefinition {
        graph_id: "recovery".into(),
        id: fixture_support::component_id(46),
        query: query.into(),
        language: ComputationQueryLanguage::Cypher,
        output_stream: StreamId::try_new("query/out").expect("stream"),
        outbox_capacity: NonZeroUsize::new(2).expect("capacity"),
    }
}

#[derive(Default)]
struct ConsumerState {
    rows: std::sync::Mutex<std::collections::HashMap<RecordId, Record>>,
    snapshots: AtomicUsize,
    fail_snapshot: std::sync::atomic::AtomicBool,
    handled: AtomicUsize,
}

struct RecoverySink {
    descriptor: ComponentDescriptor,
    state: Arc<ConsumerState>,
    batching: bool,
}

impl RecoverySink {
    fn new(state: Arc<ConsumerState>) -> Self {
        Self {
            descriptor: ComponentDescriptor::try_new(
                fixture_support::component_id(101),
                vec![PortDescriptor::new(
                    PortId::try_new("in").expect("port"),
                    PortDirection::Input,
                    QueryChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )
            .expect("descriptor"),
            state,
            batching: false,
        }
    }
    fn apply(&self, input: &ChangeEnvelope, reset: bool) {
        let mut rows = self.state.rows.lock().expect("rows");
        if reset {
            rows.clear();
        }
        for operation in input.changes().operations() {
            match operation {
                ChangeOperation::Added { after, .. } | ChangeOperation::Updated { after, .. } => {
                    rows.insert(after.identity().clone(), after.clone());
                }
                ChangeOperation::Deleted { identity, .. } => {
                    rows.remove(identity.identity());
                }
            }
        }
    }
}

#[async_trait]
impl ComputationComponent for RecoverySink {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl EnvelopeSink for RecoverySink {
    fn batching(&self) -> anyhow::Result<Option<SinkBatching>> {
        Ok(self.batching.then_some(SinkBatching {
            max_inputs: 4,
            max_operations: 16,
            max_bytes: 65536,
            max_delay_ms: 10,
        }))
    }
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    fn snapshot_consumer(&mut self, _port: &PortId) -> Option<&mut dyn SnapshotConsumer> {
        Some(self)
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        self.state.handled.fetch_add(1, Ordering::SeqCst);
        self.apply(&input.envelope, false);
        Ok(())
    }
}

#[async_trait]
impl SnapshotConsumer for RecoverySink {
    async fn replace_snapshot(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        if self.state.fail_snapshot.swap(false, Ordering::SeqCst) {
            anyhow::bail!("snapshot handler failed");
        }
        self.apply(&input.envelope, true);
        self.state.snapshots.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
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

fn single_port(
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

/// What one graph run of the plugin query observed.
struct Run {
    failure: Option<String>,
    outputs: Vec<ChangeEnvelope>,
    snapshot: Option<QueryResultSnapshot>,
}

/// Run the plugin query `text` with `bindings` over `inputs` (emitted by
/// source component 77) until it fails or has published `expected`
/// envelopes, then read its results.
async fn run(
    text: &str,
    bindings: plugin_query::Bindings,
    inputs: Vec<ChangeEnvelope>,
    expected: Option<usize>,
) -> Run {
    let definition = definition(text);
    let query = definition.id.clone();
    let source = fixture_support::component_id(77);
    let sink = fixture_support::component_id(101);
    let catalog = QueryResultsCatalog::new("recovery").unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let endpoint =
        |id: &ComponentId, port: &str| Endpoint::new(id.clone(), PortId::try_new(port).unwrap());
    let builder = plugin_query::add(
        ComputationGraph::builder("recovery")
            .source(
                ComponentName::try_new("source").unwrap(),
                Box::new(Feed {
                    descriptor: single_port(
                        source.clone(),
                        "out",
                        PortDirection::Output,
                        &GraphChangeCodec::schema(),
                    ),
                    events: inputs.into(),
                }),
            )
            .bind_stream(
                endpoint(&source, "out"),
                StreamId::try_new("source/out").unwrap(),
            ),
        ComponentName::try_new("query").unwrap(),
        &definition,
        bindings.catalog(catalog.clone()),
    )
    .expect("plugin query")
    .sink(
        ComponentName::try_new("sink").unwrap(),
        Box::new(Collect {
            descriptor: single_port(
                sink.clone(),
                "in",
                PortDirection::Input,
                &QueryChangeCodec::schema(),
            ),
            events: events.clone(),
        }),
    )
    .connect(
        EdgeDefinition::new(endpoint(&source, "out"), endpoint(&query, "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .connect(
        EdgeDefinition::new(endpoint(&query, "out"), endpoint(&sink, "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    );
    let published = events.clone();
    let (failure, snapshot) = graph_run::observe_stoppable(builder, move |control| {
        Box::pin(async move {
            let failure = tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    if let Some(failure) = graph_run::failure(&control, &query) {
                        return Some(failure);
                    }
                    if expected.is_some_and(|expected| published.lock().unwrap().len() >= expected)
                    {
                        return None;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("query neither published nor failed");
            let snapshot = catalog
                .snapshot(&query, Duration::from_millis(500))
                .await
                .ok();
            if failure.is_none() {
                // The sink can record an output before the query durably
                // confirms its handoff; a cancellation in that window replays
                // the output on the next run. Stop first so later runs see
                // only confirmed history.
                graph_run::stop(&control).await;
            }
            (failure, snapshot)
        })
    })
    .await;
    let outputs = events.lock().unwrap().clone();
    Run {
        failure,
        outputs,
        snapshot,
    }
}

fn bootstrap(calls: Arc<AtomicUsize>) -> plugin_query::Bindings {
    plugin_query::Bindings::default().bootstrap(Arc::new(Bootstrap { calls, fail: false }))
}

#[tokio::test]
async fn invalid_bootstrap_watermarks_fail_before_reading_or_publishing_snapshot() {
    for duplicate in [false, true] {
        let failed = run(
            "MATCH (n:Person) RETURN n.name AS name",
            plugin_query::Bindings::default().bootstrap(Arc::new(InvalidWatermarks { duplicate })),
            Vec::new(),
            None,
        )
        .await;
        let failure = failed.failure.expect("invalid watermark");
        assert!(
            failure.contains(if duplicate {
                "duplicate"
            } else {
                "checkpoint limit"
            }),
            "{failure}"
        );
        assert!(failed.outputs.is_empty());
    }
}

/// A persistent plugin query over the RocksDB index provider plugin recovers
/// its rows and checkpoints on reopen: the replayed input is deduplicated by
/// its committed source checkpoint and only the later input is evaluated.
#[tokio::test]
async fn rocksdb_index_plugin_recovers_rows_and_checkpoints_on_reopen() {
    use drasi_host_sdk::computation::{
        IndexProviderRequest, PluginLibrary, ProviderCreateRequest, ProviderScope,
    };
    let directory = tempfile::tempdir().expect("temp");
    let plugin = PluginLibrary::from_definition(
        drasi_index_rocksdb::computation::plugin().expect("RocksDB plugin definition"),
    )
    .expect("RocksDB plugin");
    let entry = plugin
        .index_providers()
        .first()
        .expect("RocksDB index provider factory")
        .clone();
    let provider = entry
        .create(&IndexProviderRequest {
            request: ProviderCreateRequest {
                implementation: entry.metadata().implementation.clone(),
                configuration_version: entry.metadata().configuration_version,
                configuration: serde_json::json!({"path": "indexes"}),
                scope: ProviderScope {
                    instance: "recovery".into(),
                    graph: None,
                    resource: "indexes".into(),
                },
            },
            storage_root: Some(directory.path().into()),
        })
        .await
        .expect("RocksDB index provider");
    let resources = provider
        .create_indexes("recovery", &fixture_support::component_id(46))
        .await
        .expect("indexes");
    assert!(
        resources.atomic_result_transaction().is_ok(),
        "the provider guarantees one transaction for the query's output"
    );
    resources
        .cleanup()
        .expect("I/O owner")
        .shutdown()
        .await
        .expect("cleanup");
    let text = "MATCH (n:Person) RETURN n.name AS name";
    let first = run(
        text,
        plugin_query::Bindings::default().provider(provider.clone()),
        vec![envelope(1, "Alice", false)],
        Some(1),
    )
    .await;
    assert_eq!(first.failure, None);
    assert_eq!(
        QueryChangeCodec::query_sequence(&first.outputs[0]).unwrap(),
        1
    );
    let reopened = run(
        text,
        plugin_query::Bindings::default().provider(provider),
        vec![envelope(1, "Alice", false), envelope(2, "Alicia", true)],
        Some(1),
    )
    .await;
    assert_eq!(reopened.failure, None);
    assert_eq!(reopened.outputs.len(), 1);
    assert_eq!(
        QueryChangeCodec::query_sequence(&reopened.outputs[0]).unwrap(),
        2
    );
    let snapshot = reopened.snapshot.expect("snapshot");
    assert_eq!(snapshot.rows.len(), 1);
    assert_eq!(snapshot.as_of_sequence, 2);
}

#[tokio::test]
async fn bootstrap_is_separate_from_creation_and_filters_covered_live_input() {
    let calls = Arc::new(AtomicUsize::new(0));
    let bootstrapped = run(
        "MATCH (n:Person) RETURN n.name AS name",
        bootstrap(calls.clone()),
        vec![envelope(1, "Alice", false), envelope(2, "Alicia", true)],
        Some(1),
    )
    .await;
    assert_eq!(bootstrapped.failure, None);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    // The covered live event produced nothing; only the new one is published.
    assert_eq!(bootstrapped.outputs.len(), 1);
    assert_eq!(
        QueryChangeCodec::query_sequence(&bootstrapped.outputs[0]).unwrap(),
        1
    );
    let snapshot = bootstrapped.snapshot.expect("snapshot");
    assert_eq!(snapshot.rows.len(), 1);
    assert_eq!(snapshot.as_of_sequence, 1);
}

#[tokio::test]
async fn checkpointed_batches_record_each_handled_prefix_and_deduplicate_replay() {
    let produced = run(
        "MATCH (n:Person) RETURN n.name AS name",
        bootstrap(Arc::new(AtomicUsize::new(0))),
        vec![envelope(2, "Alicia", true), envelope(3, "Carol", true)],
        Some(2),
    )
    .await;
    assert_eq!(produced.failure, None);
    let inputs: Vec<_> = produced
        .outputs
        .into_iter()
        .map(|envelope| InputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("in").unwrap(),
            envelope,
        })
        .collect();
    assert_eq!(inputs.len(), 2);
    let state = Arc::new(ConsumerState::default());
    let mut inner = RecoverySink::new(state.clone());
    inner.batching = true;
    let progress = Arc::new(MemoryConsumerProgress::default());
    let mut sink = CheckpointedSink::new(Box::new(inner), progress.clone()).unwrap();
    let retry = inputs
        .iter()
        .map(|input| InputEnvelope {
            execution_context: Default::default(),
            port: input.port.clone(),
            envelope: input.envelope.clone(),
        })
        .collect();
    sink.handle_batch(inputs).await.unwrap();
    assert_eq!(
        progress
            .load(
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-00000000002e")
                    .expect("fixture UUID")
            )
            .await
            .unwrap()
            .unwrap()
            .sequence,
        2
    );
    sink.handle_batch(retry).await.unwrap();
    assert_eq!(state.handled.load(Ordering::SeqCst), 2);
}

struct LateBindingSource {
    descriptor: ComponentDescriptor,
    receiver: tokio::sync::mpsc::UnboundedReceiver<ChangeEnvelope>,
}

#[async_trait]
impl ComputationComponent for LateBindingSource {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl EnvelopeSource for LateBindingSource {
    async fn next(&mut self) -> anyhow::Result<Option<OutputEnvelope>> {
        Ok(self.receiver.recv().await.map(|envelope| OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out").expect("port"),
            envelope,
        }))
    }
}

struct LateBindingSink {
    descriptor: ComponentDescriptor,
    sender: tokio::sync::mpsc::UnboundedSender<ChangeEnvelope>,
}

#[async_trait]
impl ComputationComponent for LateBindingSink {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl EnvelopeSink for LateBindingSink {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Accepted
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        self.sender.send(input.envelope).map_err(Into::into)
    }
}

#[tokio::test(flavor = "current_thread")]
async fn bootstrapped_query_delivers_live_updates_to_second_batch_consumers() -> anyhow::Result<()>
{
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        for start_before_binding in [false, true] {
            let core = query_support::builder().with_allow_external_component_ids(true).build().await?;
            let endpoint = |component: u128, port: &str| Endpoint::new(fixture_support::component_id(component), PortId::try_new(port).expect("port"));
            let (send_input, receive_input) = tokio::sync::mpsc::unbounded_channel();
            let (early_sender, mut early_receiver) = tokio::sync::mpsc::unbounded_channel();
            let source = LateBindingSource {
                descriptor: ComponentDescriptor::try_new(fixture_support::component_id(77), vec![
                    PortDescriptor::new(PortId::try_new("out")?, PortDirection::Output, GraphChangeCodec::schema().descriptor().clone(), PipeRequirements::default()),
                ])?, receiver: receive_input,
            };
            let sink = |id: u128, sender| -> anyhow::Result<LateBindingSink> {
                Ok(LateBindingSink { descriptor: ComponentDescriptor::try_new(fixture_support::component_id(id), vec![
                    PortDescriptor::new(PortId::try_new("in")?, PortDirection::Input, QueryChangeCodec::schema().descriptor().clone(), PipeRequirements::default()),
                ])?, sender })
            };
            let mut first = ComponentBatch::builder().source(ComponentName::try_new("source")?, Box::new(source))
                .sink(ComponentName::try_new("early")?, Box::new(sink(1, early_sender)?));
            let mut quiet_definition = definition("MATCH (n:Person) RETURN count(n) AS count");
            quiet_definition.id = fixture_support::component_id(754);
            quiet_definition.output_stream = StreamId::try_new("quiet/out")?;
            for (name, query) in [
                ("query", definition("MATCH (n:Person) RETURN collect({name:n.name}) AS records")),
                ("quiet", quiet_definition),
            ] {
                let indexes = ResourceId::try_new(format!("{name}-indexes"))?;
                let bootstrap = ResourceId::try_new(format!("{name}-bootstrap"))?;
                let mut specification = query_support::query_specification(&query, QueryPublicationMode::Atomic)?;
                specification.dependencies.insert(Arc::from("indexes"), vec![indexes.clone()]);
                specification.dependencies.insert(Arc::from("bootstrap"), vec![bootstrap.clone()]);
                first = first.declare_resource(ResourceSpecification {
                    id: indexes.clone(), role: ResourceRole::IndexBackend, ownership: ResourceOwnership::Borrowed, binding: Arc::from(indexes.as_str()),
                })?.provide_resource(indexes, drasi_lib::computation::v1::QueryIndexProviderResource::handle(ResourceRole::IndexBackend, Arc::new(InMemoryComputationProvider)))?
                    .declare_resource(ResourceSpecification {
                        id: bootstrap.clone(), role: ResourceRole::Bootstrap, ownership: ResourceOwnership::Borrowed, binding: Arc::from(bootstrap.as_str()),
                    })?.provide_resource(bootstrap, ResourceHandle::new(ResourceRole::Bootstrap,
                        Arc::new(QueryBootstrapResource(Arc::new(Bootstrap { calls: Arc::new(AtomicUsize::new(0)), fail: false })))))?
                    .component(ComponentName::try_new(name)?, specification, query_support::query_factory());
            }
            let first = first
                .bind_stream(endpoint(77, "out"), StreamId::try_new("source/out")?)
                .bind_stream(endpoint(46, "out"), StreamId::try_new("query/out")?)
                .bind_stream(endpoint(754, "out"), StreamId::try_new("quiet/out")?)
                .connect(EdgeDefinition::new(endpoint(77,"out"),endpoint(46,"in")), Box::new(BoundedPipeConfig { capacity: 32 }))
                .connect(EdgeDefinition::new(endpoint(77,"out"),endpoint(754,"in")), Box::new(BoundedPipeConfig { capacity: 32 }))
                .connect(EdgeDefinition::new(endpoint(46,"out"),endpoint(1,"in")), Box::new(BoundedPipeConfig { capacity: 32 }))
                .connect(EdgeDefinition::new(endpoint(754,"out"),endpoint(1,"in")), Box::new(BoundedPipeConfig { capacity: 32 }))
                .build()?;
            core.add_components(first).await?;
            if start_before_binding {
                core.start().await.map_err(|error| anyhow::Error::from(error).context(format!(
                    "first batch startup: {:?}",
                    core.computation_control().map(|control| control.observed())
                )))?;
                core.component_by_name(&drasi_core_types::ComponentName::try_new("query").expect("fixture component name"))?.wait_started().await?;
                let reader = core.query_manager().get_query_instance_by_name(&drasi_core_types::ComponentName::try_new("query").expect("fixture component name")).await.map_err(anyhow::Error::msg)?;
                let snapshot = reader.fetch_snapshot().await?;
                assert_eq!(core.get_query_results_by_name(&drasi_core_types::ComponentName::try_new("query").expect("fixture component name")).await?.len(), 1);
                assert_eq!(snapshot.as_of_sequence, 0);
            }
            let (late_sender, mut late_receiver) = tokio::sync::mpsc::unbounded_channel();
            let mut second = ComponentBatch::builder().sink(ComponentName::try_new("late")?, Box::new(sink(2, late_sender)?)).build()?;
            for producer in [46, 754] {
                second.definition.relationships.push(DesiredRelationship {
                    definition: EdgeDefinition::new(endpoint(producer,"out"),endpoint(2,"in")),
                    pipe: DesiredPipe::Bounded { capacity: 32 }, policy: RelationshipPolicy::default(),
                });
            }
            core.add_components(second).await?;
            if !start_before_binding {
                core.start().await.map_err(|error| anyhow::Error::from(error).context(format!(
                    "combined batch startup: {:?}",
                    core.computation_control().map(|control| control.observed())
                )))?;
            }
            core.component_by_name(&drasi_core_types::ComponentName::try_new("late").expect("fixture component name"))?.wait_started().await?;
            for (sequence, name) in [(2, "Alicia"), (3, "Alice")] {
                send_input.send(envelope(sequence, name, true))?;
                for receiver in [&mut early_receiver, &mut late_receiver] {
                    let output = tokio::time::timeout(std::time::Duration::from_secs(5), receiver.recv()).await?
                        .ok_or_else(|| anyhow::anyhow!("consumer closed after binding"))?;
                    assert_eq!(output.system().sequence(), sequence - 1);
                    let decoded = QueryChangeCodec::decode_evaluation(&output)?;
                    let values = match &decoded[..] {
                        [drasi_core::evaluation::context::QueryPartEvaluationContext::Aggregation { after, .. }] => after,
                        _ => anyhow::bail!("expected one aggregation update: {decoded:?}"),
                    };
                    assert_eq!(serde_json::to_value(values)?, serde_json::json!({"records":[{"name":name}]}));
                }
            }
            core.shutdown().await?;
        }
        Ok::<_, anyhow::Error>(())
    }).await?
}
