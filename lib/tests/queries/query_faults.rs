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
    graph::{BundleResource, IndexBundle, IndexProvider, TransactionDomain},
    interface::{
        CheckpointKey, CheckpointStore, FutureElementRef, FutureQueue, IndexError, IndexSet,
        LiveResultsWriter, OutboxPageLimits, OutputPartition, PushType, RowMutation,
        SessionControl, SourceCheckpoint,
    },
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_lib::graph::*;
use std::{
    collections::{HashMap, VecDeque},
    num::NonZeroUsize,
    result::Result,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

const BOOTSTRAP: &str = "\0computation:query-bootstrap:v1";
const PENDING: &str = "\0computation:pending-output:v1";
const DELIVERED: &str = "\0computation:query-delivered:v1";
const DELIVERY_SEQUENCE: &str = "\0computation:query-delivery-sequence:v1";
const INPUT_TRANSPORT: &str = "\0computation:input-transport:v1:";

fn query_id() -> ComponentId {
    fixture_support::component_id(46)
}

fn query_output() -> OutputPartition {
    OutputPartition::Component(query_id())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fault {
    InputCheckpoint,
    ResultSequence,
    PendingStart,
    PendingStage,
    PendingClear,
    BootstrapComplete,
    LiveRows,
    ReadLiveRows,
    Commit,
    CommittedThenWait,
    DeliverySequence,
    DeliveryConfirmed,
    InputTransport,
    SchedulePush,
    ScheduleRemove,
    SchedulePop,
}

struct Injection {
    point: Fault,
    armed: AtomicBool,
    committed: tokio::sync::Notify,
}
impl Injection {
    fn new(point: Fault) -> Arc<Self> {
        Arc::new(Self {
            point,
            armed: AtomicBool::new(false),
            committed: tokio::sync::Notify::new(),
        })
    }
    fn take(&self, point: Fault) -> bool {
        self.point == point && self.armed.swap(false, Ordering::AcqRel)
    }
}
struct Session {
    inner: Arc<dyn SessionControl>,
    fault: Arc<Injection>,
}
#[async_trait]
impl SessionControl for Session {
    async fn begin(&self) -> Result<(), IndexError> {
        self.inner.begin().await
    }
    async fn commit(&self) -> Result<(), IndexError> {
        if self.fault.take(Fault::Commit) {
            return Err(IndexError::IoError);
        }
        self.inner.commit().await?;
        if self.fault.take(Fault::CommittedThenWait) {
            self.fault.committed.notify_one();
            std::future::pending().await
        } else {
            Ok(())
        }
    }
    fn rollback(&self) -> Result<(), IndexError> {
        self.inner.rollback()
    }
}

struct Checkpoints {
    inner: Arc<dyn CheckpointStore>,
    fault: Arc<Injection>,
}
#[async_trait]
impl CheckpointStore for Checkpoints {
    fn is_persistent(&self) -> bool {
        true
    }
    async fn stage_checkpoint(
        &self,
        key: &CheckpointKey,
        sequence: u64,
        position: Option<&Bytes>,
    ) -> Result<(), IndexError> {
        let metadata = key.metadata_name();
        let fault = if key.associated_checkpoint(INPUT_TRANSPORT).is_some() {
            Some(Fault::InputTransport)
        } else if metadata == Some(DELIVERY_SEQUENCE) {
            Some(Fault::DeliverySequence)
        } else if metadata == Some(DELIVERED) {
            Some(Fault::DeliveryConfirmed)
        } else if key.is_progress() {
            Some(Fault::InputCheckpoint)
        } else if metadata == Some(PENDING) && position.is_some() {
            Some(Fault::PendingStart)
        } else if metadata == Some(PENDING) && sequence > 0 {
            Some(Fault::PendingStage)
        } else if metadata == Some(PENDING) {
            Some(Fault::PendingClear)
        } else if metadata == Some(BOOTSTRAP) && sequence == 1 {
            Some(Fault::BootstrapComplete)
        } else {
            None
        };
        if fault.is_some_and(|point| self.fault.take(point)) {
            return Err(IndexError::IoError);
        }
        self.inner.stage_checkpoint(key, sequence, position).await
    }
    async fn read_checkpoint(
        &self,
        key: &CheckpointKey,
    ) -> Result<Option<SourceCheckpoint>, IndexError> {
        self.inner.read_checkpoint(key).await
    }
    async fn read_all_checkpoints(
        &self,
    ) -> Result<HashMap<CheckpointKey, SourceCheckpoint>, IndexError> {
        self.inner.read_all_checkpoints().await
    }
    async fn clear_checkpoints(&self) -> Result<(), IndexError> {
        self.inner.clear_checkpoints().await
    }
    async fn write_config_hash(&self, hash: u64) -> Result<(), IndexError> {
        self.inner.write_config_hash(hash).await
    }
    async fn read_config_hash(&self) -> Result<Option<u64>, IndexError> {
        self.inner.read_config_hash().await
    }
    async fn stage_result_sequence(
        &self,
        id: &OutputPartition,
        sequence: u64,
    ) -> Result<(), IndexError> {
        if self.fault.take(Fault::ResultSequence) {
            return Err(IndexError::IoError);
        }
        self.inner.stage_result_sequence(id, sequence).await
    }
    async fn write_result_sequence(
        &self,
        id: &OutputPartition,
        sequence: u64,
    ) -> Result<(), IndexError> {
        self.inner.write_result_sequence(id, sequence).await
    }
    async fn read_result_sequence(&self, id: &OutputPartition) -> Result<Option<u64>, IndexError> {
        self.inner.read_result_sequence(id).await
    }
    async fn write_output_generation(
        &self,
        id: &OutputPartition,
        generation: u64,
    ) -> Result<(), IndexError> {
        self.inner.write_output_generation(id, generation).await
    }
    async fn read_output_generation(
        &self,
        id: &OutputPartition,
    ) -> Result<Option<u64>, IndexError> {
        self.inner.read_output_generation(id).await
    }
}

struct Live {
    inner: Arc<dyn LiveResultsWriter>,
    fault: Arc<Injection>,
}
#[async_trait]
impl LiveResultsWriter for Live {
    async fn apply_mutations(
        &self,
        id: &ComponentId,
        rows: &[RowMutation<'_>],
    ) -> Result<(), IndexError> {
        if self.fault.take(Fault::LiveRows) {
            return Err(IndexError::IoError);
        }
        self.inner.apply_mutations(id, rows).await
    }
    async fn read_snapshot(&self, id: &ComponentId) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
        if self.fault.take(Fault::ReadLiveRows) {
            return Err(IndexError::IoError);
        }
        self.inner.read_snapshot(id).await
    }
    async fn read_page(
        &self,
        id: &ComponentId,
        after: Option<u64>,
        limits: OutboxPageLimits,
    ) -> Result<Vec<(u64, Vec<u8>)>, IndexError> {
        if self.fault.take(Fault::ReadLiveRows) {
            return Err(IndexError::IoError);
        }
        self.inner.read_page(id, after, limits).await
    }
    async fn clear(&self, id: &ComponentId) -> Result<(), IndexError> {
        self.inner.clear(id).await
    }
    async fn row_count(&self, id: &ComponentId) -> Result<usize, IndexError> {
        self.inner.row_count(id).await
    }
}

struct Provider {
    inner: Arc<dyn IndexProvider>,
    fault: Arc<Injection>,
}

struct SchedulingQueue {
    inner: Arc<dyn FutureQueue>,
    fault: Arc<Injection>,
}

#[async_trait]
impl FutureQueue for SchedulingQueue {
    async fn push(
        &self,
        push_type: PushType,
        position: usize,
        signature: u64,
        element: &ElementReference,
        original_time: u64,
        due_time: u64,
    ) -> Result<bool, IndexError> {
        let result = self
            .inner
            .push(
                push_type,
                position,
                signature,
                element,
                original_time,
                due_time,
            )
            .await?;
        if self.fault.take(Fault::SchedulePush) {
            return Err(IndexError::IoError);
        }
        Ok(result)
    }
    async fn remove(&self, position: usize, signature: u64) -> Result<(), IndexError> {
        self.inner.remove(position, signature).await?;
        if self.fault.take(Fault::ScheduleRemove) {
            return Err(IndexError::IoError);
        }
        Ok(())
    }
    async fn pop(&self) -> Result<Option<FutureElementRef>, IndexError> {
        let result = self.inner.pop().await?;
        if self.fault.take(Fault::SchedulePop) {
            assert!(
                result.is_some(),
                "fault must follow an actual scheduled pop"
            );
            return Err(IndexError::IoError);
        }
        Ok(result)
    }
    async fn peek_due_time(&self) -> Result<Option<u64>, IndexError> {
        self.inner.peek_due_time().await
    }
    async fn clear(&self) -> Result<(), IndexError> {
        self.inner.clear().await
    }
}
#[async_trait]
impl IndexProvider for Provider {
    async fn create_indexes(
        &self,
        graph: &str,
        id: &ComponentId,
    ) -> Result<IndexBundle, IndexError> {
        let original = self.inner.create_indexes(graph, id).await?;
        let set = original.indexes();
        let control: Arc<dyn SessionControl> = Arc::new(Session {
            inner: set.session_control.clone(),
            fault: self.fault.clone(),
        });
        let domain = TransactionDomain::new(control.clone());
        let result = IndexBundle::try_new(
            IndexSet {
                element_index: set.element_index.clone(),
                archive_index: set.archive_index.clone(),
                result_index: set.result_index.clone(),
                future_queue: Arc::new(SchedulingQueue {
                    inner: set.future_queue.clone(),
                    fault: self.fault.clone(),
                }),
                session_control: control,
            },
            Some(domain.clone()),
            Some(BundleResource::participating(
                Arc::new(Checkpoints {
                    inner: original.checkpoint_store().expect("checkpoint").clone(),
                    fault: self.fault.clone(),
                }),
                &domain,
            )),
            Some(BundleResource::participating(
                original.outbox_writer().expect("outbox").clone(),
                &domain,
            )),
            Some(BundleResource::participating(
                Arc::new(Live {
                    inner: original.live_results_writer().expect("live").clone(),
                    fault: self.fault.clone(),
                }),
                &domain,
            )),
        )
        .map_err(IndexError::other)?;
        Ok(result
            .with_cleanup(original.cleanup().expect("owner").clone())
            .with_durability(original.durability()))
    }
    fn durability(&self) -> drasi_core::graph::StorageDurability {
        self.inner.durability()
    }
}
fn provider(path: &std::path::Path) -> Arc<dyn IndexProvider> {
    Arc::new(drasi_index_rocksdb::testing::provider(path))
}
fn definition(temporal: bool) -> ContinuousQueryDefinition {
    ContinuousQueryDefinition {
        graph_id: "faults".into(),
        id: query_id(),
        query: if temporal {
            "MATCH (n:Person) WHERE drasi.trueLater(true, 2000) RETURN n.name AS name"
        } else {
            "MATCH (n:Person) RETURN n.name AS name"
        }
        .into(),
        language: GraphQueryLanguage::Cypher,
        output_stream: StreamId::try_new("query/out").expect("stream"),
        outbox_capacity: NonZeroUsize::new(16).expect("capacity"),
    }
}
fn input(sequence: u64) -> ChangeEnvelope {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("people", "one"),
            labels: Arc::from([Arc::from("Person")]),
            effective_from: 999 + sequence,
        },
        properties: ElementPropertyMap::from(
            serde_json::json!({"name": format!("name-{sequence}")}),
        ),
    };
    GraphChangeCodec::encode_change(
        if sequence == 1 {
            SourceChange::Insert { element }
        } else {
            SourceChange::update(element)
        },
        StreamId::try_new("source/out").expect("stream"),
        sequence,
        None,
    )
    .expect("input")
}

fn scheduling_definition(point: Fault) -> ContinuousQueryDefinition {
    let mut definition = definition(true);
    definition.query = if point == Fault::ScheduleRemove {
        "MATCH (n:Person) WITH n, drasi.trueUntil(n.active, n.due) AS scheduled WHERE scheduled AND n.visible RETURN n.name AS name"
    } else {
        "MATCH (n:Person) WHERE drasi.trueLater(n.active, n.due) RETURN n.name AS name"
    }.into();
    definition
}

fn scheduling_input(sequence: u64, active: bool, due: u64) -> ChangeEnvelope {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new("people", "one"),
            labels: Arc::from([Arc::from("Person")]),
            effective_from: 1000 + sequence,
        },
        properties: ElementPropertyMap::from(serde_json::json!({
            "name":"scheduled", "active":active, "due":due, "visible":false
        })),
    };
    GraphChangeCodec::encode_change(
        if sequence == 1 {
            SourceChange::Insert { element }
        } else {
            SourceChange::update(element)
        },
        StreamId::try_new("source/out").unwrap(),
        sequence,
        None,
    )
    .unwrap()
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

fn endpoint(id: ComponentId, port: &str) -> Endpoint {
    Endpoint::new(id, PortId::try_new(port).expect("port"))
}

fn port(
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
    snapshot: Option<plugin_query::Results>,
    retained: Option<Vec<ChangeEnvelope>>,
    retained_after_first: Option<Vec<ChangeEnvelope>>,
}

/// Run the plugin query over `inputs` (emitted by source component 77)
/// until it fails or `done` holds for its published outputs, then, unless
/// it failed, read its results once it is ready.
async fn run(
    definition: ContinuousQueryDefinition,
    bindings: plugin_query::Bindings,
    inputs: Vec<ChangeEnvelope>,
    done: impl Fn(&[ChangeEnvelope]) -> bool + Send + Sync + 'static,
) -> Run {
    let source = fixture_support::component_id(77);
    let reaction = fixture_support::component_id(101);
    let events = Arc::new(Mutex::new(Vec::new()));
    let builder = plugin_query::add(
        Graph::builder("faults")
            .source(
                ComponentName::try_new("source").unwrap(),
                Box::new(Feed {
                    descriptor: port(
                        source.clone(),
                        "out",
                        PortDirection::Output,
                        &GraphChangeCodec::schema(),
                    ),
                    events: inputs.into(),
                }),
            )
            .bind_stream(
                endpoint(source.clone(), "out"),
                StreamId::try_new("source/out").unwrap(),
            ),
        ComponentName::try_new("query").unwrap(),
        &definition,
        bindings,
    )
    .expect("plugin query")
    .reaction(
        ComponentName::try_new("reaction").unwrap(),
        Box::new(Collect {
            descriptor: port(
                reaction.clone(),
                "in",
                PortDirection::Input,
                &QueryChangeCodec::schema(),
            ),
            events: events.clone(),
        }),
    )
    .connect(
        EdgeDefinition::new(endpoint(source, "out"), endpoint(query_id(), "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    )
    .connect(
        EdgeDefinition::new(endpoint(query_id(), "out"), endpoint(reaction, "in")),
        Box::new(BoundedPipeConfig { capacity: 1 }),
    );
    let published = events.clone();
    let (failure, snapshot, retained, retained_after_first) =
        graph_run::observe_stoppable(builder, move |control| {
            Box::pin(async move {
                let failure = tokio::time::timeout(Duration::from_secs(15), async {
                    loop {
                        if let Some(failure) = graph_run::failure(&control, &query_id()) {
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
                if failure.is_some() {
                    return (failure, None, None, None);
                }
                // Each read first waits for the query to finish recovery
                // and become ready, which a run with nothing to publish
                // reaches only after `done` holds; the bound is a hang guard.
                let ready = Duration::from_secs(15);
                let snapshot = plugin_query::snapshot_within(&control, &query_id(), ready)
                    .await
                    .ok();
                let retained = plugin_query::replay_within(&control, &query_id(), 0, ready)
                    .await
                    .ok();
                let retained_after_first =
                    plugin_query::replay_within(&control, &query_id(), 1, ready)
                        .await
                        .ok();
                // The reaction can record an output before the query durably
                // confirms its handoff; a cancellation in that window
                // leaves the output unconfirmed for the next run. Stop
                // first so later runs see only confirmed history.
                graph_run::stop(&control).await;
                (failure, snapshot, retained, retained_after_first)
            })
        })
        .await;
    let outputs = events.lock().unwrap().clone();
    Run {
        failure,
        outputs,
        snapshot,
        retained,
        retained_after_first,
    }
}

fn count(expected: usize) -> impl Fn(&[ChangeEnvelope]) -> bool + Send + Sync + 'static {
    move |outputs| outputs.len() >= expected
}

fn never() -> impl Fn(&[ChangeEnvelope]) -> bool + Send + Sync + 'static {
    |_| false
}

fn injected(base: &Arc<dyn IndexProvider>, fault: &Arc<Injection>) -> plugin_query::Bindings {
    plugin_query::Bindings::default().provider(Arc::new(Provider {
        inner: base.clone(),
        fault: fault.clone(),
    }))
}

fn query_sequence(output: &ChangeEnvelope) -> u64 {
    QueryChangeCodec::query_sequence(output).expect("query sequence")
}

/// Wait until the committed checkpoint of the raw `source/out` stream is
/// `sequence`.
fn committed(
    progress: &Arc<QuerySourceProgress>,
    sequence: u64,
) -> impl Fn(&[ChangeEnvelope]) -> bool + Send + Sync + 'static {
    let progress = progress.clone();
    move |_| {
        progress
            .snapshot()
            .checkpoints
            .get(&SourceProgressKey::Stream(
                StreamId::try_new("source/out").unwrap(),
            ))
            .is_some_and(|checkpoint| checkpoint.sequence == sequence)
    }
}

/// The durable state an independent reader of the storage observes.
struct Stored {
    progress: bool,
    result_sequence: u64,
    outputs: usize,
    rows: usize,
    due: Option<u64>,
}

async fn stored(base: &Arc<dyn IndexProvider>) -> anyhow::Result<Stored> {
    let stored = base.create_indexes("faults", &query_id()).await?;
    let checkpoints = stored.checkpoint_store().unwrap();
    let state = Stored {
        progress: checkpoints
            .read_all_checkpoints()
            .await?
            .keys()
            .any(|key| key.is_progress()),
        result_sequence: checkpoints
            .read_result_sequence(&query_output())
            .await?
            .unwrap_or(0),
        outputs: stored
            .outbox_writer()
            .unwrap()
            .read_from(&query_output(), 0)
            .await?
            .len(),
        rows: stored
            .live_results_writer()
            .unwrap()
            .read_snapshot(&query_id())
            .await?
            .len(),
        due: stored.indexes().future_queue.peek_due_time().await?,
    };
    stored.cleanup().unwrap().shutdown().await?;
    Ok(state)
}

#[tokio::test]
async fn schedule_writes_and_pops_roll_back_with_input_state_and_recover_exactly_once(
) -> anyhow::Result<()> {
    for point in [Fault::SchedulePush, Fault::SchedulePop] {
        schedule_fault(point).await?;
    }
    Ok(())
}

#[tokio::test]
async fn schedule_removal_rolls_back_with_input_state_and_recovers_exactly_once(
) -> anyhow::Result<()> {
    schedule_fault(Fault::ScheduleRemove).await
}

async fn schedule_fault(point: Fault) -> anyhow::Result<()> {
    // The graph's scheduler runs on the physical clock: a pending future is
    // staged ahead of now, and only a popped one must become due during the
    // test.
    let now = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis(),
    )?;
    let due = now
        + if point == Fault::ScheduleRemove {
            60_000
        } else {
            1_500
        };
    {
        let directory = tempfile::tempdir()?;
        let base = provider(directory.path());
        let fault = Injection::new(point);
        let progress = Arc::new(QuerySourceProgress::new("faults", query_id())?);
        if point != Fault::SchedulePush {
            let scheduled = run(
                scheduling_definition(point),
                plugin_query::Bindings::default()
                    .provider(base.clone())
                    .progress(progress.clone()),
                vec![scheduling_input(1, true, due)],
                committed(&progress, 1),
            )
            .await;
            assert_eq!(scheduled.failure, None, "{point:?}");
            assert!(scheduled.outputs.is_empty());
        }
        let progress = Arc::new(QuerySourceProgress::new("faults", query_id())?);
        fault.armed.store(true, Ordering::Release);
        let failed = run(
            scheduling_definition(point),
            injected(&base, &fault).progress(progress.clone()),
            match point {
                Fault::SchedulePush => vec![scheduling_input(1, true, due)],
                Fault::ScheduleRemove => {
                    vec![scheduling_input(1, true, due), scheduling_input(2, false, due)]
                }
                // The due pop is the first work of the reopened query.
                _ => vec![scheduling_input(1, true, due)],
            },
            never(),
        )
        .await;
        assert!(failed.failure.is_some(), "{point:?}");
        assert!(
            !fault.armed.load(Ordering::Acquire),
            "scheduled fault was not exercised"
        );
        assert!(failed.outputs.is_empty());
        let state = stored(&base).await?;
        assert_eq!(
            state.due,
            (point != Fault::SchedulePush).then_some(due),
            "{point:?}"
        );
        assert_eq!(state.outputs, 0);
        assert_eq!(state.rows, 0);

        let progress = Arc::new(QuerySourceProgress::new("faults", query_id())?);
        let expected = usize::from(point != Fault::ScheduleRemove);
        let last = if point == Fault::ScheduleRemove { 2 } else { 1 };
        let checkpoint = committed(&progress, last);
        let recovered = run(
            scheduling_definition(point),
            plugin_query::Bindings::default()
                .provider(base.clone())
                .progress(progress.clone()),
            match point {
                Fault::SchedulePush => vec![scheduling_input(1, true, due)],
                Fault::ScheduleRemove => {
                    vec![scheduling_input(1, true, due), scheduling_input(2, false, due)]
                }
                _ => Vec::new(),
            },
            move |outputs| outputs.len() >= expected && checkpoint(outputs),
        )
        .await;
        assert_eq!(recovered.failure, None, "{point:?}");
        assert_eq!(recovered.outputs.len(), expected, "{point:?}");
        for output in &recovered.outputs {
            let result = QueryChangeCodec::to_query_result(output)?;
            assert!(matches!(&result.results[..],
                [drasi_lib::channels::ResultDiff::Add { data, .. }] if data["name"] == "scheduled"));
        }
        assert_eq!(recovered.snapshot.expect("snapshot").rows.len(), expected);
        assert_eq!(
            stored(&base).await?.due,
            None,
            "the wakeup ran exactly once"
        );
    }
    Ok(())
}

#[tokio::test]
async fn atomic_fault_matrix_rolls_back_all_output_and_source_progress_before_fencing() {
    for point in [Fault::LiveRows, Fault::ResultSequence, Fault::Commit] {
        let temp = tempfile::tempdir().expect("temp");
        let base = provider(temp.path());
        let fault = Injection::new(point);
        let progress = Arc::new(QuerySourceProgress::new("faults", query_id()).expect("scope"));
        fault.armed.store(true, Ordering::Release);
        let failed = run(
            definition(false),
            injected(&base, &fault).progress(progress.clone()),
            vec![input(1), input(2)],
            never(),
        )
        .await;
        assert!(failed.failure.is_some(), "{point:?}");
        assert!(
            !fault.armed.load(Ordering::Acquire),
            "{point:?} was not exercised"
        );
        assert!(failed.outputs.is_empty(), "same-instance failure fence");
        assert!(
            progress.snapshot().checkpoints.is_empty(),
            "failed writes cannot acknowledge source progress"
        );
        let state = stored(&base).await.expect("independent reopen");
        assert!(!state.progress, "{point:?}");
        assert_eq!(state.result_sequence, 0);
        assert_eq!(state.outputs, 0);
        assert_eq!(state.rows, 0);

        let progress = Arc::new(QuerySourceProgress::new("faults", query_id()).expect("scope"));
        let reopened = run(
            definition(false),
            plugin_query::Bindings::default()
                .provider(base)
                .progress(progress.clone()),
            vec![input(1)],
            count(1),
        )
        .await;
        assert_eq!(reopened.failure, None, "consistent rollback");
        assert_eq!(
            query_sequence(&reopened.outputs[0]),
            1,
            "checkpoint rolled back"
        );
        graph_run::eventually("the replayed input's checkpoint", || {
            progress
                .snapshot()
                .checkpoints
                .get(&SourceProgressKey::Stream(
                    StreamId::try_new("source/out").expect("stream"),
                ))
                .is_some_and(|checkpoint| checkpoint.sequence == 1)
        })
        .await;
    }
}

#[tokio::test]
async fn outbox_overflow_eviction_rolls_back_with_failed_output_and_stays_bounded_after_restart() {
    let temp = tempfile::tempdir().expect("temp");
    let base = provider(temp.path());
    let fault = Injection::new(Fault::LiveRows);
    let definition = || {
        let mut query = definition(false);
        query.outbox_capacity = NonZeroUsize::new(2).expect("capacity");
        query
    };
    let first = run(
        definition(),
        injected(&base, &fault),
        vec![input(1), input(2)],
        count(2),
    )
    .await;
    assert_eq!(first.failure, None);
    fault.armed.store(true, Ordering::Release);
    let failed = run(
        definition(),
        injected(&base, &fault),
        vec![input(3)],
        never(),
    )
    .await;
    assert!(failed.failure.is_some());
    let replayed = run(
        definition(),
        plugin_query::Bindings::default().provider(base.clone()),
        vec![input(3)],
        count(1),
    )
    .await;
    assert_eq!(replayed.failure, None, "recover rolled-back eviction");
    assert_eq!(replayed.outputs.len(), 1);
    let result = QueryChangeCodec::to_query_result(&replayed.outputs[0]).expect("result");
    assert!(matches!(
        result.results.as_slice(),
        [drasi_lib::channels::ResultDiff::Update { before, after, .. }]
            if before == &serde_json::json!({"name": "name-2"})
                && after == &serde_json::json!({"name": "name-3"})
    ));
    let state = stored(&base).await.expect("retained output");
    assert_eq!(state.outputs, 2, "retention stays bounded");
    let reopened = run(
        definition(),
        plugin_query::Bindings::default().provider(base),
        Vec::new(),
        |_| true,
    )
    .await;
    assert!(
        reopened.retained.is_none(),
        "the evicted prefix is not replayable"
    );
    assert_eq!(
        reopened
            .retained_after_first
            .expect("retained suffix")
            .iter()
            .map(query_sequence)
            .collect::<Vec<_>>(),
        vec![2, 3]
    );
}

#[tokio::test]
async fn non_atomic_pending_marker_stage_and_clear_failures_have_distinct_recovery_boundaries() {
    for point in [Fault::PendingStart, Fault::PendingStage, Fault::PendingClear] {
        let temp = tempfile::tempdir().expect("temp");
        let base = provider(temp.path());
        let fault = Injection::new(point);
        fault.armed.store(true, Ordering::Release);
        let failed = run(
            definition(false),
            injected(&base, &fault).publication(QueryPublicationMode::NonAtomic),
            vec![input(1)],
            never(),
        )
        .await;
        assert!(failed.failure.is_some(), "{point:?}");
        assert!(
            !fault.armed.load(Ordering::Acquire),
            "{point:?} was not exercised"
        );
        let reopened = run(
            definition(false),
            plugin_query::Bindings::default()
                .provider(base)
                .publication(QueryPublicationMode::NonAtomic),
            vec![input(1)],
            count(1),
        )
        .await;
        if point == Fault::PendingStart {
            assert_eq!(
                reopened.failure, None,
                "initial fence failed before evaluation began"
            );
            assert_eq!(query_sequence(&reopened.outputs[0]), 1);
        } else {
            let failure = reopened
                .failure
                .expect("successful core commit, incomplete publication");
            assert!(failure.contains("publication is incomplete"), "{failure}");
        }
    }
}

struct Bootstrap;
#[async_trait]
impl SubscriberBootstrapProvider for Bootstrap {
    async fn snapshot(&self) -> anyhow::Result<BootstrapSnapshot> {
        Ok(BootstrapSnapshot {
            changes: Box::pin(futures::stream::iter([Ok(input(1))])),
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

#[tokio::test]
async fn recovery_io_failure_does_not_authorize_auto_reset_of_committed_state() {
    struct NoBootstrap;
    #[async_trait]
    impl SubscriberBootstrapProvider for NoBootstrap {
        async fn snapshot(&self) -> anyhow::Result<BootstrapSnapshot> {
            panic!("a storage read outage must not trigger destructive bootstrap")
        }
    }

    let temp = tempfile::tempdir().expect("temp");
    let base = provider(temp.path());
    let first = run(
        definition(false),
        plugin_query::Bindings::default().provider(base.clone()),
        vec![input(1)],
        count(1),
    )
    .await;
    assert_eq!(first.failure, None, "committed input");
    let fault = Injection::new(Fault::ReadLiveRows);
    fault.armed.store(true, Ordering::Release);
    let unavailable = run(
        definition(false),
        injected(&base, &fault)
            .set("recovery", serde_json::json!("autoReset"))
            .bootstrap(Arc::new(NoBootstrap)),
        Vec::new(),
        never(),
    )
    .await;
    let failure = unavailable.failure.expect("storage outage");
    assert!(!failure.contains("reset"), "{failure}");
    let recovered = run(
        definition(false),
        plugin_query::Bindings::default().provider(base),
        Vec::new(),
        |_| true,
    )
    .await;
    assert_eq!(recovered.failure, None);
    let snapshot = recovered.snapshot.expect("committed state retained");
    assert_eq!(snapshot.as_of_sequence, 1);
    assert_eq!(snapshot.rows.len(), 1);
    let retained = recovered.retained.expect("outbox");
    assert_eq!(retained.len(), 1);
    assert_eq!(QueryChangeCodec::query_generation(&retained[0]).unwrap(), 0);
}

#[tokio::test]
async fn bootstrap_projection_and_completion_checkpoint_failures_keep_handoff_closed_until_reset() {
    {
        let point = Fault::LiveRows;
        let temp = tempfile::tempdir().expect("temp");
        let base = provider(temp.path());
        let fault = Injection::new(point);
        fault.armed.store(true, Ordering::Release);
        let failed = run(
            definition(false),
            injected(&base, &fault).bootstrap(Arc::new(Bootstrap)),
            vec![input(2)],
            never(),
        )
        .await;
        assert!(failed.failure.is_some(), "{point:?}");
        assert!(
            failed.outputs.is_empty(),
            "failed bootstrap must close live ingress"
        );
        let strict = run(
            definition(false),
            plugin_query::Bindings::default()
                .provider(base.clone())
                .bootstrap(Arc::new(Bootstrap)),
            Vec::new(),
            never(),
        )
        .await;
        let failure = strict.failure.expect("incomplete durable marker");
        assert!(failure.contains("bootstrap"), "{point:?}: {failure}");
        let reset = run(
            definition(false),
            plugin_query::Bindings::default()
                .provider(base)
                .set("recovery", serde_json::json!("autoReset"))
                .bootstrap(Arc::new(Bootstrap)),
            vec![input(1), input(2)],
            count(1),
        )
        .await;
        assert_eq!(reset.failure, None, "complete new snapshot");
        assert_eq!(reset.outputs.len(), 1, "covered watermark");
        let result = QueryChangeCodec::to_query_result(&reset.outputs[0]).expect("result");
        assert!(matches!(
            result.results.as_slice(),
            [drasi_lib::channels::ResultDiff::Update { after, .. }]
                if after == &serde_json::json!({"name": "name-2"})
        ));
    }
}

#[tokio::test]
async fn strict_recovery_rejects_missing_or_gapped_committed_output() {
    for gap in [false, true] {
        let temp = tempfile::tempdir().expect("temp");
        let base = provider(temp.path());
        let first = run(
            definition(false),
            plugin_query::Bindings::default().provider(base.clone()),
            vec![input(1), input(2), input(3)],
            count(3),
        )
        .await;
        assert_eq!(first.failure, None);
        {
            let resources = base
                .create_indexes("faults", &query_id())
                .await
                .expect("resources");
            let outbox = resources.outbox_writer().expect("outbox");
            let rows = outbox
                .read_from(&query_output(), 0)
                .await
                .expect("retained");
            assert_eq!(rows.len(), 3);
            resources
                .indexes()
                .session_control
                .begin()
                .await
                .expect("begin");
            outbox.clear(&query_output()).await.expect("clear");
            if gap {
                for (sequence, bytes) in rows.iter().filter(|(sequence, _)| *sequence != 2) {
                    outbox
                        .append(&query_output(), *sequence, bytes)
                        .await
                        .expect("interior gap");
                }
            }
            resources
                .indexes()
                .session_control
                .commit()
                .await
                .expect("commit corruption");
            resources
                .cleanup()
                .expect("owner")
                .shutdown()
                .await
                .expect("cleanup");
        }
        let reopened = run(
            definition(false),
            plugin_query::Bindings::default().provider(base),
            Vec::new(),
            never(),
        )
        .await;
        assert!(
            reopened.failure.is_some(),
            "cannot infer lost output (gap: {gap})"
        );
    }
}
