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
#[cfg(feature = "computation-rocksdb-tests")]
use fixture_support::FixtureDrasiLibBuilderExt as _;
#[path = "query_support/mod.rs"]
mod query_support;

use async_trait::async_trait;
use drasi_core::{
    computation::InMemoryComputationProvider,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_lib::{
    computation::v1::*,
    state_store::{MemoryStateStoreProvider, StateStoreProvider},
};
use std::{
    num::NonZeroUsize,
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

const TEXT: &str = "MATCH (p:Person) RETURN p.name AS name";
const IDENTITY_ANNOTATION: &str = "drasi.query-recovery-identity.v1";

#[test]
fn memory_backed_progress_does_not_become_durable_through_a_state_store_wrapper() {
    use drasi_core::interface::{FailureMode, StorageDurability};

    let provider = Arc::new(MemoryStateStoreProvider::new());
    let wrapped = StateStoreConsumerProgress::new(
        "graph",
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001a7")
            .expect("fixture UUID"),
        provider.clone(),
    )
    .expect("progress");
    let memory = MemoryConsumerProgress::default();
    let indexed = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(IndexConsumerProgress::open(
            &InMemoryComputationProvider,
            "graph",
            &fixture_support::component_id(0x1a7),
        ))
        .expect("progress");
    assert_eq!(provider.durability(), StorageDurability::VOLATILE);
    for progress in [&wrapped as &dyn ConsumerProgressStore, &memory, &indexed] {
        assert_eq!(progress.durability(), StorageDurability::VOLATILE);
        assert!(progress
            .durability()
            .require(FailureMode::ProcessRestart)
            .is_err());
    }
}

fn id(value: &str) -> ComponentId {
    fixture_support::component_id(match value {
        "query" => 1,
        "replay" => 2,
        "sink" => 3,
        "invalid" => 4,
        other => panic!("missing explicit fixture component ID for {other}"),
    })
}

fn progress_partition() -> drasi_lib::StorePartition {
    drasi_lib::StorePartition::component(fixture_support::component_id(424))
        .in_scope(&drasi_lib::StorageScope::new("computation-consumer:67"))
}

fn input(envelope: ChangeEnvelope) -> InputEnvelope {
    InputEnvelope {
        execution_context: Default::default(),
        port: PortId::try_new("in").unwrap(),
        envelope,
    }
}

fn definition(capacity: usize) -> ContinuousQueryDefinition {
    ContinuousQueryDefinition {
        graph_id: "consumers".into(),
        id: id("query"),
        query: TEXT.into(),
        language: ComputationQueryLanguage::Cypher,
        output_stream: StreamId::try_new("query/out").unwrap(),
        outbox_capacity: NonZeroUsize::new(capacity).unwrap(),
    }
}

fn change(sequence: u64, name: &str) -> ChangeEnvelope {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("people", "one"),
            labels: vec!["Person".into()].into(),
            effective_from: sequence,
        },
        properties: ElementPropertyMap::from(serde_json::json!({"name": name})),
    };
    GraphChangeCodec::encode_change(
        if sequence == 1 {
            SourceChange::Insert { element }
        } else {
            SourceChange::update(element)
        },
        StreamId::try_new("people/out").unwrap(),
        sequence,
        None,
    )
    .unwrap()
}

struct Feed {
    descriptor: ComponentDescriptor,
    events: std::collections::VecDeque<ChangeEnvelope>,
}
#[async_trait]
impl ComputationComponent for Feed {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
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

struct Capture {
    descriptor: ComponentDescriptor,
    outputs: Arc<Mutex<Vec<ChangeEnvelope>>>,
}
#[async_trait]
impl ComputationComponent for Capture {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}
#[async_trait]
impl EnvelopeSink for Capture {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        self.outputs.lock().unwrap().push(input.envelope);
        Ok(())
    }
}

/// The plugin query's published outputs for one volatile incarnation fed
/// with `names` as successive updates of one person.
async fn emit(capacity: usize, names: &[&str]) -> Vec<ChangeEnvelope> {
    let source = fixture_support::component_id(6);
    let capture = fixture_support::component_id(7);
    let source_out = Endpoint::new(source.clone(), PortId::try_new("out").unwrap());
    let outputs = Arc::new(Mutex::new(Vec::new()));
    let builder = plugin_query::add(
        ComputationGraph::builder("consumers")
            .source(
                ComponentName::try_new("people").unwrap(),
                Box::new(Feed {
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
                    events: names
                        .iter()
                        .enumerate()
                        .map(|(index, name)| change(index as u64 + 1, name))
                        .collect(),
                }),
            )
            .bind_stream(source_out.clone(), StreamId::try_new("people/out").unwrap()),
        ComponentName::try_new("query").unwrap(),
        &definition(capacity),
        plugin_query::Bindings::default(),
    )
    .unwrap()
    .sink(
        ComponentName::try_new("capture").unwrap(),
        Box::new(Capture {
            descriptor: ComponentDescriptor::try_new(
                capture.clone(),
                vec![PortDescriptor::new(
                    PortId::try_new("in").unwrap(),
                    PortDirection::Input,
                    QueryChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )
            .unwrap(),
            outputs: outputs.clone(),
        }),
    )
    .connect(
        EdgeDefinition::new(source_out, input_endpoint(id("query"))),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .connect(
        EdgeDefinition::new(
            Endpoint::new(id("query"), PortId::try_new("out").unwrap()),
            input_endpoint(capture),
        ),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    );
    let published = outputs.clone();
    let expected = names.len();
    graph_run::observe(builder, move |_| {
        Box::pin(async move {
            graph_run::eventually("the query's outputs", || {
                published.lock().unwrap().len() >= expected
            })
            .await;
        })
    })
    .await;
    let outputs = outputs.lock().unwrap().clone();
    outputs
}

fn input_endpoint(component: ComponentId) -> Endpoint {
    Endpoint::new(component, PortId::try_new("in").unwrap())
}

/// The consumer checkpoint naming `output`'s query incarnation at `sequence`.
fn checkpoint(output: &ChangeEnvelope, sequence: u64) -> ConsumerCheckpoint {
    ConsumerCheckpoint {
        sequence,
        generation: QueryChangeCodec::query_generation(output).unwrap(),
        identity: QueryRecoveryIdentity::from_envelope(output).unwrap(),
    }
}

fn sink_without_skips(progress: Arc<dyn ConsumerProgressStore>) -> CheckpointedSink {
    sink(progress, Arc::new(Handled::default()), false)
}

#[derive(Default)]
struct Handled {
    rows: Mutex<im::HashMap<RecordId, Record>>,
    sequences: Mutex<Vec<u64>>,
    replacements: AtomicUsize,
    fail_snapshot: AtomicBool,
    fail_sequence: AtomicU64,
    block_snapshot: AtomicBool,
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
}

impl Handled {
    fn apply(&self, envelope: &ChangeEnvelope, replace: bool) {
        let mut rows = self.rows.lock().unwrap();
        if replace {
            rows.clear();
        }
        for operation in envelope.changes().operations() {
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

    fn names(&self) -> Vec<String> {
        self.rows
            .lock()
            .unwrap()
            .values()
            .map(|row| {
                QueryChangeCodec::decode_row(row).unwrap().values["name"]
                    .to_string()
                    .trim_matches('"')
                    .to_owned()
            })
            .collect()
    }
}

struct Sink {
    descriptor: ComponentDescriptor,
    state: Arc<Handled>,
    completion: SinkCompletion,
}

impl Sink {
    fn new(state: Arc<Handled>) -> Self {
        Self {
            descriptor: ComponentDescriptor::try_new(
                id("sink"),
                vec![PortDescriptor::new(
                    PortId::try_new("in").unwrap(),
                    PortDirection::Input,
                    QueryChangeCodec::schema().descriptor().clone(),
                    PipeRequirements::default(),
                )],
            )
            .unwrap(),
            state,
            completion: SinkCompletion::Handled,
        }
    }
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
        self.completion
    }
    fn snapshot_consumer(&mut self, port: &PortId) -> Option<&mut dyn SnapshotConsumer> {
        (port.as_str() == "in").then_some(self as &mut dyn SnapshotConsumer)
    }
    async fn handle(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        let sequence = QueryChangeCodec::query_sequence(&input.envelope)?;
        if self.state.fail_sequence.load(Ordering::Acquire) == sequence {
            self.state.fail_sequence.store(0, Ordering::Release);
            anyhow::bail!("injected handling failure");
        }
        self.state.apply(&input.envelope, false);
        self.state.sequences.lock().unwrap().push(sequence);
        Ok(())
    }
}

#[async_trait]
impl SnapshotConsumer for Sink {
    async fn replace_snapshot(&mut self, input: InputEnvelope) -> anyhow::Result<()> {
        if self.state.block_snapshot.swap(false, Ordering::AcqRel) {
            self.state.entered.notify_one();
            self.state.release.notified().await;
        }
        if self.state.fail_snapshot.swap(false, Ordering::AcqRel) {
            self.state.rows.lock().unwrap().clear();
            anyhow::bail!("injected partial snapshot failure");
        }
        self.state.apply(&input.envelope, true);
        self.state.replacements.fetch_add(1, Ordering::AcqRel);
        Ok(())
    }
}

fn sink(
    progress: Arc<dyn ConsumerProgressStore>,
    state: Arc<Handled>,
    skips: bool,
) -> CheckpointedSink {
    let sink = CheckpointedSink::new(Box::new(Sink::new(state)), progress).unwrap();
    if skips {
        sink.allow_skipped_resets()
    } else {
        sink
    }
}

#[tokio::test]
async fn checkpointed_sink_independently_rejects_unexplained_gaps_and_acceptance_only_sinks() {
    let outputs = emit(4, &["Alice", "Bob", "Charlie"]).await;
    let [first, second, third] = <[ChangeEnvelope; 3]>::try_from(outputs).unwrap();
    for skips in [false, true] {
        let progress = Arc::new(MemoryConsumerProgress::default());
        let handled = Arc::new(Handled::default());
        let mut sink = sink(progress.clone(), handled.clone(), skips);
        sink.handle(input(first.clone())).await.unwrap();
        let error = sink.handle(input(third.clone())).await.unwrap_err();
        assert!(matches!(
            error.downcast_ref::<ConsumerRecoveryError>(),
            Some(ConsumerRecoveryError::Gap { .. })
        ));
        assert_eq!(
            progress.load(&id("query")).await.unwrap(),
            Some(checkpoint(&first, 1))
        );
        assert_eq!(handled.names(), ["Alice"]);
        sink.handle(input(second.clone())).await.unwrap();
        sink.handle(input(third.clone())).await.unwrap();
        sink.handle(input(third.clone())).await.unwrap();
        assert_eq!(*handled.sequences.lock().unwrap(), [1, 2, 3]);
    }
    let mut accepted = Sink::new(Arc::new(Handled::default()));
    accepted.completion = SinkCompletion::Accepted;
    assert!(CheckpointedSink::new(
        Box::new(accepted),
        Arc::new(MemoryConsumerProgress::default()),
    )
    .is_err());
}
/// Consumer progress whose next `failures` handled commits fail.
struct FailingWrites {
    inner: MemoryConsumerProgress,
    failures: AtomicUsize,
}

#[async_trait]
impl ConsumerProgressStore for FailingWrites {
    async fn load(&self, query: &ComponentId) -> anyhow::Result<Option<ConsumerCheckpoint>> {
        self.inner.load(query).await
    }
    async fn commit_handled(
        &self,
        query: &ComponentId,
        checkpoint: ConsumerCheckpoint,
    ) -> anyhow::Result<()> {
        if self
            .failures
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |left| {
                left.checked_sub(1)
            })
            .is_ok()
        {
            anyhow::bail!("injected checkpoint write failure");
        }
        self.inner.commit_handled(query, checkpoint).await
    }
    async fn allocate_sequence(&self, stream: &StreamId) -> anyhow::Result<u64> {
        self.inner.allocate_sequence(stream).await
    }
}

/// A checkpoint write that fails after the effect: `Strict` and `AutoReset`
/// report it (the delivery is retried and the effect repeats); `AutoSkipGap`
/// continues past it, and only a restart before a later successful write
/// redelivers the inputs since the last stored checkpoint.
#[tokio::test]
async fn checkpoint_write_failures_stop_or_continue_under_the_sink_policy() {
    let outputs = emit(4, &["Alice", "Bob", "Charlie"]).await;
    let [first, second, third] = <[ChangeEnvelope; 3]>::try_from(outputs).unwrap();
    for policy in [
        ConsumerRecoveryPolicy::Strict,
        ConsumerRecoveryPolicy::AutoReset,
        ConsumerRecoveryPolicy::AutoSkipGap,
    ] {
        let progress = Arc::new(FailingWrites {
            inner: MemoryConsumerProgress::default(),
            failures: AtomicUsize::new(0),
        });
        let handled = Arc::new(Handled::default());
        let mut sink =
            sink(progress.clone(), handled.clone(), false).checkpoint_failure_policy(policy);
        sink.handle(input(first.clone())).await.unwrap();
        // The second write fails after its effect.
        progress.failures.store(1, Ordering::Release);
        let result = sink.handle(input(second.clone())).await;
        if policy == ConsumerRecoveryPolicy::AutoSkipGap {
            result.unwrap();
            sink.handle(input(second.clone())).await.unwrap();
            assert_eq!(
                *handled.sequences.lock().unwrap(),
                [1, 2],
                "no repeat in process"
            );
            sink.handle(input(third.clone())).await.unwrap();
            assert_eq!(*handled.sequences.lock().unwrap(), [1, 2, 3]);
            assert_eq!(
                progress.load(&id("query")).await.unwrap(),
                Some(checkpoint(&third, 3)),
                "a later write advances past the unstored one"
            );
        } else {
            assert!(result.is_err(), "{policy:?} reports the failed write");
            assert_eq!(
                progress.load(&id("query")).await.unwrap(),
                Some(checkpoint(&first, 1))
            );
            sink.handle(input(second.clone())).await.unwrap();
            sink.handle(input(third.clone())).await.unwrap();
            assert_eq!(
                *handled.sequences.lock().unwrap(),
                [1, 2, 2, 3],
                "the retried delivery repeats its effect"
            );
        }
    }
    // AutoSkipGap: a restart before the next successful write redelivers.
    let progress = Arc::new(FailingWrites {
        inner: MemoryConsumerProgress::default(),
        failures: AtomicUsize::new(0),
    });
    let handled = Arc::new(Handled::default());
    let mut sink = sink(progress.clone(), handled.clone(), false)
        .checkpoint_failure_policy(ConsumerRecoveryPolicy::AutoSkipGap);
    sink.handle(input(first.clone())).await.unwrap();
    progress.failures.store(1, Ordering::Release);
    sink.handle(input(second.clone())).await.unwrap();
    drop(sink);
    let mut restarted = restarted_sink(progress.clone(), handled.clone());
    restarted.handle(input(second.clone())).await.unwrap();
    assert_eq!(*handled.sequences.lock().unwrap(), [1, 2, 2]);
    assert_eq!(
        progress.load(&id("query")).await.unwrap(),
        Some(checkpoint(&second, 2))
    );
}

fn restarted_sink(
    progress: Arc<dyn ConsumerProgressStore>,
    state: Arc<Handled>,
) -> CheckpointedSink {
    sink(progress, state, false).checkpoint_failure_policy(ConsumerRecoveryPolicy::AutoSkipGap)
}

fn without_identity(envelope: &ChangeEnvelope) -> ChangeEnvelope {
    let mut result = ChangeEnvelope::new(
        envelope.id().clone(),
        envelope.changes().clone(),
        envelope.system().as_ref().clone(),
    );
    let mut entries: Vec<_> = envelope.annotations().entries().collect();
    entries.reverse();
    for entry in entries {
        if entry.key() != IDENTITY_ANNOTATION {
            result.append_annotation(entry).unwrap();
        }
    }
    result
}

#[tokio::test]
async fn untrusted_missing_malformed_wrong_scope_and_stale_identity_are_not_invented_or_adopted() {
    let valid = emit(4, &["Alice"]).await.remove(0);
    let owner = QueryRecoveryIdentity::from_envelope(&valid).unwrap();
    let mut malformed = valid.clone();
    malformed
        .append_annotation(
            ContextEntry::try_new(
                id("invalid"),
                IDENTITY_ANNOTATION,
                ContextValue::Bytes(Arc::from(&b"not-json"[..])),
            )
            .unwrap(),
        )
        .unwrap();
    let mut wrong_scope = valid.clone();
    QueryRecoveryIdentity::try_new(
        "other-graph",
        id("query"),
        owner.configuration_hash(),
        owner.incarnation(),
    )
    .unwrap()
    .annotate(&mut wrong_scope, &id("invalid"))
    .unwrap();
    let mut wrong_config = valid.clone();
    QueryRecoveryIdentity::try_new(
        owner.graph_id(),
        id("query"),
        owner.configuration_hash() ^ 1,
        owner.incarnation(),
    )
    .unwrap()
    .annotate(&mut wrong_config, &id("invalid"))
    .unwrap();
    for invalid in [without_identity(&valid), malformed, wrong_scope, wrong_config] {
        let progress = Arc::new(MemoryConsumerProgress::default());
        let mut sink = sink_without_skips(progress.clone());
        sink.handle(input(valid.clone())).await.unwrap();
        assert!(sink.handle(input(invalid)).await.is_err());
        assert_eq!(
            progress.load(&id("query")).await.unwrap(),
            Some(checkpoint(&valid, 1))
        );
    }
}

#[tokio::test]
async fn unidentified_unknown_or_malformed_persisted_progress_is_rejected_without_overwrite() {
    let checkpoint = checkpoint(&emit(2, &["Alice"]).await[0], 1);
    let record = serde_json::json!({"version": 2, "checkpoint": checkpoint});
    let mut unknown = record.clone();
    unknown["version"] = 999.into();
    let mut missing_identity = record.clone();
    missing_identity["checkpoint"]
        .as_object_mut()
        .unwrap()
        .remove("identity");
    let mut missing_incarnation = record.clone();
    missing_incarnation["checkpoint"]["identity"]
        .as_object_mut()
        .unwrap()
        .remove("incarnation");
    let mut missing_scope = record.clone();
    missing_scope["checkpoint"]["identity"]
        .as_object_mut()
        .unwrap()
        .remove("construction_scope");
    let mut wrong_query = record.clone();
    wrong_query["checkpoint"]["identity"]["query_id"] = "other".into();
    for bytes in [
        vec![0; 16],
        b"{".to_vec(),
        serde_json::to_vec(&unknown).unwrap(),
        serde_json::to_vec(&missing_identity).unwrap(),
        serde_json::to_vec(&missing_incarnation).unwrap(),
        serde_json::to_vec(&missing_scope).unwrap(),
        serde_json::to_vec(&wrong_query).unwrap(),
    ] {
        let provider = Arc::new(MemoryStateStoreProvider::new());
        provider
            .set(
                &progress_partition(),
                &format!("handled:{}", id("query")),
                bytes.clone(),
            )
            .await
            .unwrap();
        let progress = Arc::new(
            StateStoreConsumerProgress::new(
                "g",
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001a8")
                    .expect("fixture UUID"),
                provider.clone(),
            )
            .unwrap(),
        );
        assert!(progress.load(&id("query")).await.is_err());
        assert!(progress
            .commit_handled(&id("query"), checkpoint.clone())
            .await
            .is_err());
        assert_eq!(
            provider
                .get(&progress_partition(), &format!("handled:{}", id("query")))
                .await
                .unwrap(),
            Some(bytes)
        );
    }
}

#[cfg(feature = "computation-rocksdb-tests")]
mod construction_scopes {
    use super::*;
    use drasi_core::interface::{
        CreatedIndexes, IndexBackendPlugin, IndexError, OutboxWriter, OutputPartition,
    };
    use drasi_index_rocksdb::RocksDbIndexProvider;
    use drasi_lib::{
        ComponentName, ComponentStatus, DrasiLib, Query, StorageBackendRef, StorageScope,
    };
    use drasi_source_application::{
        ApplicationSource, ApplicationSourceConfig, PropertyMapBuilder,
    };
    use std::{collections::HashMap, path::Path, result::Result};

    type Captured = Arc<Mutex<Vec<(StorageScope, Vec<u8>)>>>;

    struct CaptureProvider {
        inner: RocksDbIndexProvider,
        captured: Captured,
    }

    #[async_trait]
    impl IndexBackendPlugin for CaptureProvider {
        async fn create_indexes(&self, query: &ComponentId) -> Result<CreatedIndexes, IndexError> {
            self.create_scoped_indexes(&StorageScope::default(), query)
                .await
        }

        async fn create_scoped_indexes(
            &self,
            scope: &StorageScope,
            query: &ComponentId,
        ) -> Result<CreatedIndexes, IndexError> {
            let mut indexes = self.inner.create_scoped_indexes(scope, query).await?;
            indexes.outbox_writer = indexes.outbox_writer.map(|inner| {
                Arc::new(CaptureOutbox {
                    inner,
                    scope: scope.clone(),
                    captured: self.captured.clone(),
                }) as Arc<dyn OutboxWriter>
            });
            Ok(indexes)
        }

        fn is_volatile(&self) -> bool {
            self.inner.is_volatile()
        }

        fn supports_atomic_query_output(&self) -> bool {
            self.inner.supports_atomic_query_output()
        }
    }

    struct CaptureOutbox {
        inner: Arc<dyn OutboxWriter>,
        scope: StorageScope,
        captured: Captured,
    }

    impl CaptureOutbox {
        fn record(&self, query: &OutputPartition, data: &[u8]) {
            if query == &OutputPartition::Component(id("query")) {
                self.captured
                    .lock()
                    .unwrap()
                    .push((self.scope.clone(), data.to_vec()));
            }
        }
    }

    #[async_trait]
    impl OutboxWriter for CaptureOutbox {
        async fn append(
            &self,
            query: &OutputPartition,
            sequence: u64,
            data: &[u8],
        ) -> Result<(), IndexError> {
            self.inner.append(query, sequence, data).await?;
            self.record(query, data);
            Ok(())
        }

        async fn append_and_trim(
            &self,
            query: &OutputPartition,
            sequence: u64,
            data: &[u8],
            retain_from: u64,
        ) -> Result<usize, IndexError> {
            let count = self
                .inner
                .append_and_trim(query, sequence, data, retain_from)
                .await?;
            self.record(query, data);
            Ok(count)
        }

        async fn read_from(
            &self,
            query: &OutputPartition,
            after: u64,
        ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
            self.inner.read_from(query, after).await
        }

        async fn read_latest_sequence(
            &self,
            query: &OutputPartition,
        ) -> Result<Option<u64>, IndexError> {
            self.inner.read_latest_sequence(query).await
        }

        async fn clear(&self, query: &OutputPartition) -> Result<(), IndexError> {
            self.inner.clear(query).await
        }

        async fn trim_before(
            &self,
            query: &OutputPartition,
            sequence: u64,
        ) -> Result<usize, IndexError> {
            self.inner.trim_before(query, sequence).await
        }

        async fn trim_to_capacity(
            &self,
            query: &OutputPartition,
            capacity: usize,
        ) -> Result<usize, IndexError> {
            self.inner.trim_to_capacity(query, capacity).await
        }
    }

    async fn ordinary_output(
        root: &Path,
        instance: &str,
        name: &str,
        head: u64,
        provider: Arc<CaptureProvider>,
    ) -> anyhow::Result<(StorageScope, ChangeEnvelope)> {
        let (source, handle) = ApplicationSource::new(
            fixture_support::component_id(5),
            ApplicationSourceConfig {
                properties: HashMap::new(),
                durability: Some(drasi_lib::DurabilityConfig {
                    enabled: true,
                    ..Default::default()
                }),
            },
        )?;
        let before = provider.captured.lock().unwrap().len();
        let core = DrasiLib::builder()
            // Scope isolation and reopen deliberately reuse these fixture UUIDs.
            .with_allow_external_component_ids(true)
            .with_query_factory(super::query_support::query_factory())
            .with_id(instance)
            .with_index_provider("rocks", provider.clone())
            .with_wal_provider(Arc::new(drasi_wal_redb::RedbWalProvider::new(
                root.join(format!("wal-{instance}")),
            )))
            .with_fixture_source(ComponentName::try_new("people")?, source)
            .with_query(
                Query::cypher(ComponentName::try_new("query")?)
                    .with_id(id("query"))
                    .query(TEXT)
                    .from_input_by_name(ComponentName::try_new("people")?)
                    .enable_bootstrap(false)
                    .with_storage_backend(StorageBackendRef::Named("rocks".into()))
                    .build()?,
            )
            .build()
            .await?;
        core.start().await?;
        tokio::time::timeout(Duration::from_secs(15), async {
            while core.get_query_status_by_id(&id("query")).await? != ComponentStatus::Running {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        handle
            .send_node_insert(
                name,
                vec!["Person"],
                PropertyMapBuilder::new().with_string("name", name).build(),
            )
            .await?;
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                let snapshot = core
                    .subscribe_query_results_by_id(&id("query"))
                    .await?
                    .snapshot;
                if snapshot.as_of_sequence == head {
                    break;
                }
                anyhow::ensure!(snapshot.as_of_sequence < head, "unexpected output sequence");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        let (scope, bytes) = {
            let captured = provider.captured.lock().unwrap();
            assert!(captured.len() > before);
            captured.last().unwrap().clone()
        };
        let mut codec = EnvelopeCodec::new(NonZeroUsize::new(1 << 20).unwrap());
        codec.register_schema(QueryChangeCodec::schema())?;
        let output = codec.decode(&bytes)?;
        core.shutdown().await?;
        drop(handle);
        drop(core);
        Ok((scope, output))
    }

    #[tokio::test]
    #[ignore = "legacy Source input; port in legacy-removal activity 7"]
    async fn ordinary_persistent_producers_bind_instance_scope_and_keep_it_across_reopen() {
        std::fs::create_dir_all("target/computation-consumer-recovery").unwrap();
        let directory = tempfile::Builder::new()
            .tempdir_in("target/computation-consumer-recovery")
            .unwrap();
        let provider = Arc::new(CaptureProvider {
            inner: RocksDbIndexProvider::new(directory.path().join("indexes"), false, false),
            captured: Arc::default(),
        });
        let (scope_a, alice) =
            ordinary_output(directory.path(), "alpha", "Alice", 1, provider.clone())
                .await
                .unwrap();
        let (scope_b, bob) = ordinary_output(directory.path(), "beta", "Bob", 1, provider.clone())
            .await
            .unwrap();
        let a = QueryRecoveryIdentity::from_envelope(&alice).unwrap();
        let b = QueryRecoveryIdentity::from_envelope(&bob).unwrap();
        assert_eq!(QueryChangeCodec::query_sequence(&alice).unwrap(), 1);
        assert_eq!(QueryChangeCodec::query_sequence(&bob).unwrap(), 1);
        assert_eq!(
            QueryChangeCodec::query_generation(&alice).unwrap(),
            QueryChangeCodec::query_generation(&bob).unwrap(),
        );
        assert_ne!(
            scope_a, scope_b,
            "the backend partitions really are independent"
        );
        assert_eq!(
            a.graph_id(),
            b.graph_id(),
            "ordinary query graph names are local"
        );
        assert_eq!(a.query_id(), b.query_id());
        assert_eq!(a.configuration_hash(), b.configuration_hash());
        assert!(a.incarnation().is_none() && b.incarnation().is_none());
        assert_eq!(a.construction_scope(), "alpha");
        assert_eq!(b.construction_scope(), "beta");
        assert_ne!(a, b);
        let progress = Arc::new(MemoryConsumerProgress::default());
        let handled = Arc::new(Handled::default());
        let mut sink = sink(progress.clone(), handled.clone(), false);
        sink.handle(input(alice)).await.unwrap();
        assert!(sink.handle(input(bob)).await.is_err());
        assert_eq!(handled.names(), ["Alice"]);
        assert_eq!(
            progress.load(&id("query")).await.unwrap().unwrap().identity,
            a
        );

        let (reopened_scope, reopened) =
            ordinary_output(directory.path(), "alpha", "Alicia", 2, provider)
                .await
                .unwrap();
        assert_eq!(reopened_scope, scope_a);
        assert_eq!(QueryRecoveryIdentity::from_envelope(&reopened).unwrap(), a);
        sink.handle(input(reopened)).await.unwrap();
        assert_eq!(
            progress.load(&id("query")).await.unwrap().unwrap().sequence,
            2
        );
    }
}

#[tokio::test]
async fn authorized_new_incarnations_can_reset_lower_but_stale_commits_and_decisions_cannot() {
    let previous = checkpoint(&emit(2, &["Alice"]).await[0], 7);
    let target = checkpoint(&emit(2, &["Alice"]).await[0], 0);
    assert_ne!(previous.identity, target.identity, "a new incarnation");
    let provider = Arc::new(MemoryStateStoreProvider::new());
    let stores: Vec<Arc<dyn ConsumerProgressStore>> = vec![
        Arc::new(MemoryConsumerProgress::default()),
        Arc::new(
            IndexConsumerProgress::open(
                &InMemoryComputationProvider,
                "g",
                &fixture_support::component_id(0x1a9),
            )
            .await
            .unwrap(),
        ),
        Arc::new(
            StateStoreConsumerProgress::new(
                "g",
                &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001a8")
                    .expect("fixture UUID"),
                provider.clone(),
            )
            .unwrap(),
        ),
    ];
    for progress in stores {
        progress
            .commit_handled(&id("query"), previous.clone())
            .await
            .unwrap();
        assert!(progress
            .commit_handled(&id("query"), target.clone())
            .await
            .is_err());
        progress
            .commit_recovery(&id("query"), Some(previous.clone()), target.clone())
            .await
            .unwrap();
        assert!(progress
            .commit_handled(&id("query"), previous.clone())
            .await
            .is_err());
        assert!(progress
            .commit_recovery(&id("query"), Some(previous.clone()), previous.clone())
            .await
            .is_err());
        assert_eq!(
            progress.load(&id("query")).await.unwrap(),
            Some(target.clone())
        );
    }
    let reopened = StateStoreConsumerProgress::new(
        "g",
        &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001a8")
            .expect("fixture UUID"),
        provider.clone(),
    )
    .unwrap();
    assert_eq!(reopened.load(&id("query")).await.unwrap(), Some(target));
    provider
        .set(
            &progress_partition(),
            "producer:replay/out",
            u64::MAX.to_be_bytes().to_vec(),
        )
        .await
        .unwrap();
    assert!(reopened
        .allocate_sequence(&StreamId::try_new("replay/out").unwrap())
        .await
        .is_err());
}

#[tokio::test]
async fn consumer_identity_and_producer_sequence_survive_an_actual_state_store_reopen() {
    std::fs::create_dir_all("target/computation-consumer-recovery").unwrap();
    let directory = tempfile::Builder::new()
        .tempdir_in("target/computation-consumer-recovery")
        .unwrap();
    let path = directory.path().join("consumer.redb");
    let saved = checkpoint(&emit(2, &["Alice"]).await[0], 1);
    let stream = StreamId::try_new("replay/out").unwrap();
    {
        let provider =
            Arc::new(drasi_state_store_redb::RedbStateStoreProvider::new(&path).unwrap());
        let progress = StateStoreConsumerProgress::new(
            "graph",
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001a7")
                .expect("fixture UUID"),
            provider,
        )
        .unwrap();
        progress
            .commit_handled(&id("query"), saved.clone())
            .await
            .unwrap();
        assert_eq!(progress.allocate_sequence(&stream).await.unwrap(), 1);
    }
    {
        let provider =
            Arc::new(drasi_state_store_redb::RedbStateStoreProvider::new(&path).unwrap());
        let progress = StateStoreConsumerProgress::new(
            "graph",
            &drasi_core_types::ComponentId::try_new("00000000-0000-0000-0000-0000000001a7")
                .expect("fixture UUID"),
            provider,
        )
        .unwrap();
        assert_eq!(progress.load(&id("query")).await.unwrap(), Some(saved));
        assert_eq!(progress.allocate_sequence(&stream).await.unwrap(), 2);
    }
}

struct PlainSink {
    descriptor: ComponentDescriptor,
}

#[async_trait]
impl ComputationComponent for PlainSink {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl EnvelopeSink for PlainSink {
    fn completion(&self) -> SinkCompletion {
        SinkCompletion::Handled
    }
    async fn handle(&mut self, _input: InputEnvelope) -> anyhow::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn snapshot_support_is_absent_by_default_and_a_wrapped_unsupported_snapshot_is_absent() {
    let mut plain = PlainSink {
        descriptor: Sink::new(Arc::new(Handled::default())).descriptor,
    };
    let port = PortId::try_new("in").unwrap();
    assert!(plain.snapshot_consumer(&port).is_none());

    let sink = CheckpointedSink::new(Box::new(plain), Arc::new(MemoryConsumerProgress::default()))
        .unwrap();
    let mut sink = sink;
    assert!(sink.snapshot_consumer(&port).is_none());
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

/// Consumer progress in a persistent computation index provider: the durable
/// `CheckpointedSink` store that replaces the state-store wrapper.
#[cfg(feature = "computation-rocksdb-tests")]
mod index_progress {
    use super::*;
    use drasi_core::{
        computation::{ComputationIndexProvider, ComputationIndexes},
        interface::{FailureMode, StorageDurability},
        models::ElementValue,
    };
    use drasi_index_rocksdb::{computation::RocksDbComputationProvider, RocksIndexOptions};
    use std::path::Path;

    fn consumer() -> ComponentId {
        fixture_support::component_id(0x1a8)
    }

    fn provider(path: &Path, sync: bool) -> RocksDbComputationProvider {
        RocksDbComputationProvider::new(
            path,
            RocksIndexOptions::new(false, false, Default::default()).with_sync_writes(sync),
        )
    }

    async fn open(path: &Path) -> IndexConsumerProgress {
        IndexConsumerProgress::open(&provider(path, false), "g", &consumer())
            .await
            .unwrap()
    }

    /// The same storage the store uses, opened independently to plant records.
    async fn raw(path: &Path) -> ComputationIndexes {
        provider(path, false)
            .create_indexes("consumer-progress.g", &consumer())
            .await
            .unwrap()
    }

    fn reference(key: &str) -> ElementReference {
        ElementReference::new("drasi.consumer-progress", key)
    }

    async fn plant(indexes: &ComputationIndexes, key: &str, value: ElementValue) {
        let mut properties = ElementPropertyMap::new();
        properties.insert("record", value);
        let session = &indexes.indexes().session_control;
        session.begin().await.unwrap();
        indexes
            .indexes()
            .element_index
            .set_element(
                &Element::Node {
                    metadata: ElementMetadata {
                        reference: reference(key),
                        labels: Arc::from([]),
                        effective_from: 0,
                    },
                    properties,
                },
                &Vec::new(),
            )
            .await
            .unwrap();
        session.commit().await.unwrap();
    }

    async fn planted(indexes: &ComputationIndexes, key: &str) -> Option<Arc<Element>> {
        let session = &indexes.indexes().session_control;
        session.begin().await.unwrap();
        let element = indexes
            .indexes()
            .element_index
            .get_element(&reference(key))
            .await
            .unwrap();
        session.rollback().unwrap();
        element
    }

    fn temporary() -> tempfile::TempDir {
        std::fs::create_dir_all("target/computation-consumer-recovery").unwrap();
        tempfile::Builder::new()
            .tempdir_in("target/computation-consumer-recovery")
            .unwrap()
    }

    #[tokio::test]
    async fn index_progress_declares_its_provider_durability() {
        let directory = temporary();
        for (sync, expected) in [
            (false, StorageDurability::LOCAL_PROCESS_RESTART),
            (true, StorageDurability::LOCAL_POWER_LOSS),
        ] {
            let progress = IndexConsumerProgress::open(
                &provider(&directory.path().join(sync.to_string()), sync),
                "g",
                &consumer(),
            )
            .await
            .unwrap();
            assert_eq!(progress.durability(), expected);
            progress
                .durability()
                .require(FailureMode::ProcessRestart)
                .unwrap();
            assert_eq!(
                progress
                    .durability()
                    .require(FailureMode::PowerLoss)
                    .is_ok(),
                sync
            );
            progress.shutdown().await.unwrap();
        }
    }

    /// Identity, checkpoints, authorized recoveries, producer sequences and
    /// erasure all survive closing and reopening the provider's storage.
    #[tokio::test]
    async fn checkpoints_sequences_recoveries_and_erasure_survive_an_actual_reopen() {
        let directory = temporary();
        let saved = checkpoint(&emit(2, &["Alice"]).await[0], 1);
        let target = checkpoint(&emit(2, &["Alice"]).await[0], 0);
        let stream = StreamId::try_new("replay/out").unwrap();
        {
            let progress = open(directory.path()).await;
            progress
                .commit_handled(&id("query"), saved.clone())
                .await
                .unwrap();
            assert_eq!(progress.allocate_sequence(&stream).await.unwrap(), 1);
            progress.shutdown().await.unwrap();
        }
        {
            let progress = open(directory.path()).await;
            assert_eq!(
                progress.load(&id("query")).await.unwrap(),
                Some(saved.clone())
            );
            assert_eq!(progress.allocate_sequence(&stream).await.unwrap(), 2);
            assert!(progress
                .commit_handled(&id("query"), target.clone())
                .await
                .is_err());
            progress
                .commit_recovery(&id("query"), Some(saved.clone()), target.clone())
                .await
                .unwrap();
            progress.shutdown().await.unwrap();
        }
        {
            let progress = open(directory.path()).await;
            assert_eq!(
                progress.load(&id("query")).await.unwrap(),
                Some(target.clone())
            );
            assert!(progress
                .commit_recovery(&id("query"), Some(saved.clone()), saved.clone())
                .await
                .is_err());
            progress.erase().await.unwrap();
            progress.erase().await.unwrap();
            progress.shutdown().await.unwrap();
        }
        let progress = open(directory.path()).await;
        assert_eq!(progress.load(&id("query")).await.unwrap(), None);
        assert_eq!(progress.allocate_sequence(&stream).await.unwrap(), 1);
        progress.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn unidentified_unknown_or_malformed_index_progress_is_rejected_without_overwrite() {
        let checkpoint = checkpoint(&emit(2, &["Alice"]).await[0], 1);
        let record = serde_json::json!({"version": 2, "checkpoint": checkpoint});
        let mut unknown = record.clone();
        unknown["version"] = 999.into();
        let mut missing_identity = record.clone();
        missing_identity["checkpoint"]
            .as_object_mut()
            .unwrap()
            .remove("identity");
        let mut missing_incarnation = record.clone();
        missing_incarnation["checkpoint"]["identity"]
            .as_object_mut()
            .unwrap()
            .remove("incarnation");
        let mut missing_scope = record.clone();
        missing_scope["checkpoint"]["identity"]
            .as_object_mut()
            .unwrap()
            .remove("construction_scope");
        let mut wrong_query = record.clone();
        wrong_query["checkpoint"]["identity"]["query_id"] = "other".into();
        let key = format!("handled:{}", id("query"));
        let mut planted_values = vec![ElementValue::Integer(16), ElementValue::String("{".into())];
        planted_values.extend(
            [unknown, missing_identity, missing_incarnation, missing_scope, wrong_query]
                .iter()
                .map(|record| ElementValue::String(record.to_string().into())),
        );
        for value in planted_values {
            let directory = temporary();
            let indexes = raw(directory.path()).await;
            plant(&indexes, &key, value).await;
            let before = planted(&indexes, &key).await;
            let progress = open(directory.path()).await;
            assert!(progress.load(&id("query")).await.is_err());
            assert!(progress
                .commit_handled(&id("query"), checkpoint.clone())
                .await
                .is_err());
            assert!(progress
                .commit_recovery(&id("query"), None, checkpoint.clone())
                .await
                .is_err());
            assert_eq!(planted(&indexes, &key).await, before);
        }
        let directory = temporary();
        let indexes = raw(directory.path()).await;
        plant(
            &indexes,
            "producer:replay/out",
            ElementValue::String(u64::MAX.to_string().into()),
        )
        .await;
        let progress = open(directory.path()).await;
        assert!(progress
            .allocate_sequence(&StreamId::try_new("replay/out").unwrap())
            .await
            .is_err());
    }
}
