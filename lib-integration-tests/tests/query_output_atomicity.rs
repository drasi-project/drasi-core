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

//! #822: query output commits atomically with index writes and source
//! checkpoints. A persistent query over RocksDB commits the input
//! checkpoint, result sequence, outbox entry and live rows together, and the
//! staged result keeps its query timings.
//!
//! Rollback at each write before the commit, and recovery after a process
//! exit, are asserted at the provider and query plugin:
//! `components/indexes/rocksdb/tests/computation_result_transactions.rs` and
//! `components/host-sdk/tests/native_query_plugin/{durable,durable_shared}.rs`.

mod index_observation;

use anyhow::{Context, Result};
use async_trait::async_trait;
use drasi_computation_contracts::QueryInputOrigin;
use drasi_core::interface::{CheckpointKey, CheckpointStore, SourceCheckpoint};
use drasi_core::models::ElementReference;
use drasi_index_rocksdb::RocksDbIndexProvider;
use drasi_lib::application::PropertyMapBuilder;
use drasi_lib::channels::{ComponentStatus, ResultDiff};
use drasi_lib::computation::v1::{
    GraphChangeCodec, QueryChangeCodec, Record, RecordImage, ResultNodeProjector,
};
use drasi_lib::{DrasiLib, Query, RecoveryPolicy, StorageBackendRef};
use futures::StreamExt;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::timeout;

const SOURCE_ID: &str = "people-source";
const SOURCE_UUID: &str = "00000000-0000-0000-0000-000000000342";
const QUERY_ID: &str = "people-query";
const QUERY_UUID: &str = "00000000-0000-0000-0000-000000000344";
const QUERY_TEXT: &str =
    "MATCH (p:Person) RETURN p.personId AS id, p.name AS name, p.active AS active";

#[derive(Debug, Deserialize, Serialize)]
struct DurableObservation {
    source_sequence: Option<u64>,
    result_sequence: Option<u64>,
    outbox_sequences: Vec<u64>,
    live_row_count: usize,
    graph_has_person: bool,
    outbox_names: Vec<String>,
    live_names: Vec<String>,
    outbox_origins: Vec<QueryInputOrigin>,
}

fn person_name_from_diff(diff: &ResultDiff) -> Option<String> {
    let data = match diff {
        ResultDiff::Add { data, .. }
        | ResultDiff::Update { after: data, .. }
        | ResultDiff::Aggregation { after: data, .. } => data,
        ResultDiff::Delete { data, .. } => data,
        ResultDiff::Noop => return None,
    };
    data.get("name")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

/// Input progress a graph input without a source producer identity commits,
/// keyed by its stream instead of its source.
async fn stream_input_checkpoints(store: &dyn CheckpointStore) -> Result<Vec<SourceCheckpoint>> {
    Ok(store
        .read_all_checkpoints()
        .await?
        .into_iter()
        .filter_map(|(key, checkpoint)| match key {
            CheckpointKey::Associated {
                checkpoint: identity,
                name,
            } if matches!(*identity, CheckpointKey::Stream(_))
                && name.starts_with("\0computation:processing-input:v1:") =>
            {
                Some(checkpoint)
            }
            _ => None,
        })
        .collect())
}

async fn inspect_durable(rocks: &Path) -> Result<DurableObservation> {
    let created = index_observation::open_query_indexes(
        rocks,
        &drasi_core::ComponentId::try_new(QUERY_UUID).expect("fixture UUID"),
    )
    .await?;
    let store = created
        .checkpoint_store
        .as_ref()
        .context("checkpoint store")?;
    let mut source_progress: Vec<_> = index_observation::native_source_checkpoints(store.as_ref())
        .await?
        .into_values()
        .collect();
    source_progress.extend(stream_input_checkpoints(store.as_ref()).await?);
    anyhow::ensure!(
        source_progress.len() <= 1,
        "single-source fixture has unexpected source checkpoints: {source_progress:?}"
    );
    let source_sequence = source_progress
        .first()
        .map(|checkpoint| checkpoint.sequence);
    let result_sequence = store
        .read_result_sequence(&drasi_core::interface::OutputPartition::Component(
            drasi_core::ComponentId::try_new(QUERY_UUID).expect("fixture UUID"),
        ))
        .await?;
    let raw_outbox = created
        .outbox_writer
        .as_ref()
        .context("outbox")?
        .read_from(
            &drasi_core::interface::OutputPartition::Component(
                drasi_core::ComponentId::try_new(QUERY_UUID).expect("fixture UUID"),
            ),
            0,
        )
        .await?;
    let outbox_sequences: Vec<u64> = raw_outbox.iter().map(|(seq, _)| *seq).collect();
    let mut outbox_names = Vec::new();
    let mut outbox_origins = Vec::new();
    let codec = drasi_computation_plugin_sdk::wire::codec(&[QueryChangeCodec::schema()])?;
    let mut output_scope: Option<ResultNodeProjector> = None;
    for (_seq, data) in &raw_outbox {
        let envelope = codec
            .decode(data)
            .context("decode durable query envelope")?;
        let projection =
            QueryChangeCodec::projection(&envelope).context("durable query projection")?;
        match &output_scope {
            Some(scope) => assert_eq!(scope, projection.projector()),
            None => output_scope = Some(projection.projector().clone()),
        }
        let result = QueryChangeCodec::to_legacy_result(&envelope)
            .context("project the durable query envelope")?;
        let metadata = QueryChangeCodec::result_metadata(&envelope)
            .context("read durable query input origin")?;
        outbox_origins.push(
            metadata
                .input_origin
                .context("durable query output must retain its input origin")?,
        );
        for diff in &result.results {
            if let Some(name) = person_name_from_diff(diff) {
                outbox_names.push(name);
            }
        }
    }
    let live_rows = created
        .live_results_writer
        .as_ref()
        .context("live results")?
        .read_snapshot(&drasi_core::ComponentId::try_new(QUERY_UUID).expect("fixture UUID"))
        .await?;
    let live_row_count = live_rows.len();
    let mut live_names = Vec::new();
    for (signature, data) in live_rows {
        let scope = output_scope
            .as_ref()
            .context("live rows require a durable output envelope that supplies their scope")?;
        let identity = GraphChangeCodec::element_reference(
            &scope.reference(&ResultNodeProjector::signature_identity(signature))?,
        )?
        .identity()
        .clone();
        let record = Record::try_new(
            &QueryChangeCodec::schema(),
            identity,
            RecordImage::Full,
            bytes::Bytes::from(data),
        )?;
        let row =
            QueryChangeCodec::decode_row_in(scope, &record).context("decode durable live row")?;
        assert_eq!(row.dataset, scope.dataset());
        assert_eq!(row.signature, Some(signature));
        if let Some(name) = row.values.get("name") {
            live_names.push(name.to_string());
        }
    }
    created.set.session_control.begin().await?;
    let graph_has_person = created
        .set
        .element_index
        .get_element(&ElementReference::new(SOURCE_UUID, "p1"))
        .await?
        .is_some();
    created.set.session_control.rollback()?;
    drop(created);
    Ok(DurableObservation {
        source_sequence,
        result_sequence,
        outbox_sequences,
        live_row_count,
        graph_has_person,
        outbox_names,
        live_names,
        outbox_origins,
    })
}

struct Feed {
    descriptor: drasi_lib::computation::v1::ComponentDescriptor,
    stream: drasi_lib::computation::v1::StreamId,
    receiver: tokio::sync::mpsc::Receiver<drasi_core::models::SourceChange>,
    sequence: u64,
}

#[async_trait]
impl drasi_lib::computation::v1::ComputationComponent for Feed {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &drasi_lib::computation::v1::ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait]
impl drasi_lib::computation::v1::EnvelopeSource for Feed {
    async fn next(&mut self) -> Result<Option<drasi_lib::computation::v1::OutputEnvelope>> {
        let Some(change) = self.receiver.recv().await else {
            return Ok(None);
        };
        self.sequence += 1;
        Ok(Some(drasi_lib::computation::v1::OutputEnvelope {
            execution_context: Default::default(),
            port: drasi_lib::computation::v1::PortId::try_new("out")?,
            envelope: GraphChangeCodec::encode_changes(
                std::slice::from_ref(&change),
                self.stream.clone(),
                self.sequence,
                Some(chrono::Utc::now()),
            )?,
        }))
    }
}

/// The fixture: a [`Feed`] named `people-source` feeding the persistent query.
async fn build_feed_core(
    paths: &Path,
) -> Result<(
    DrasiLib,
    tokio::sync::mpsc::Sender<drasi_core::models::SourceChange>,
)> {
    use drasi_lib::computation::v1::{
        ComponentBatch, ComponentDescriptor, ComponentSemanticKind, Endpoint, PipeRequirements,
        PortDescriptor, PortDirection, PortId, StreamId,
    };
    let id = drasi_core::ComponentId::try_new(SOURCE_UUID)?;
    let stream = StreamId::try_new(format!("{id}/out"))?;
    let port = PortId::try_new("out")?;
    let (sender, receiver) = tokio::sync::mpsc::channel(64);
    let feed = Feed {
        descriptor: ComponentDescriptor::try_new(
            id.clone(),
            vec![PortDescriptor::new(
                port.clone(),
                PortDirection::Output,
                GraphChangeCodec::schema().descriptor().clone(),
                PipeRequirements::default(),
            )],
        )?
        .with_semantic_kind(ComponentSemanticKind::Source),
        stream: stream.clone(),
        receiver,
        sequence: 0,
    };
    let source = ComponentBatch::builder()
        .source(
            drasi_core::ComponentName::try_new(SOURCE_ID)?,
            Box::new(feed),
        )
        .bind_stream(Endpoint::new(id, port), stream)
        .build()?;
    let core = lib_integration_tests::query_builder()
        .with_id("query-output-atomicity")
        .with_components(source)
        .with_query(
            Query::cypher(drasi_core::ComponentName::try_new(QUERY_ID)?)
                .with_id(drasi_core::ComponentId::try_new(QUERY_UUID)?)
                .query(QUERY_TEXT)
                .from_input_by_name(drasi_core::ComponentName::try_new(SOURCE_ID)?)
                .auto_start(true)
                .enable_bootstrap(false)
                .with_outbox_capacity(32)
                .with_storage_backend(StorageBackendRef::Named("rocks".to_string()))
                .with_recovery_policy(RecoveryPolicy::Strict)
                .build()?,
        )
        .with_index_provider(
            "rocks",
            Arc::new(index_observation::ObservedIndexProvider::new(
                Arc::new(RocksDbIndexProvider::new(paths, false, false)),
                paths,
                drasi_core::ComponentId::try_new(QUERY_UUID)?,
            )),
        )
        .build()
        .await?;
    Ok((core, sender))
}

async fn wait_for_status(core: &DrasiLib, id: &str, expected: ComponentStatus) -> Result<()> {
    let component_id = core
        .component_by_name(&drasi_core::ComponentName::try_new(id)?)?
        .id()
        .clone();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let graph = core.get_graph().await.expect("graph snapshot");
        if graph.nodes.iter().any(|node| {
            node.id == drasi_lib::computation::v1::GraphEntityId::Component(component_id.clone())
                && node.status == expected
        }) {
            return Ok(());
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!("component '{id}' did not reach {expected:?}: {graph:?}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn wait_for_snapshot_seq(core: &DrasiLib, min_seq: u64) -> Result<u64> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let query = core
            .query_manager()
            .get_query_instance_by_name(
                &drasi_core::ComponentName::try_new("people-query")
                    .expect("fixture component name"),
            )
            .await
            .map_err(anyhow::Error::msg)?;
        let snapshot = query.fetch_snapshot().await?;
        if snapshot.as_of_sequence >= min_seq && !snapshot.to_vec().is_empty() {
            return Ok(snapshot.as_of_sequence);
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!(
                "snapshot did not reach seq {min_seq}; got seq={} rows={:?}",
                snapshot.as_of_sequence,
                snapshot.to_vec()
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn start_running(core: &DrasiLib) -> Result<()> {
    core.start().await?;
    wait_for_status(core, SOURCE_ID, ComponentStatus::Running).await?;
    wait_for_status(core, QUERY_ID, ComponentStatus::Running).await?;
    Ok(())
}

#[tokio::test]
async fn happy_path_commits_source_checkpoint_result_sequence_outbox_and_live_rows() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let rocks = directory.path().join("rocksdb");
    std::fs::create_dir_all(&rocks)?;
    let sequences = {
        let (core, source) = build_feed_core(&rocks).await?;
        start_running(&core).await?;
        let mut results = core
            .subscribe_query_results_by_name(&drasi_core::ComponentName::try_new(QUERY_ID)?)
            .await?
            .stream;
        source
            .send(drasi_core::models::SourceChange::Insert {
                element: drasi_core::models::Element::Node {
                    metadata: drasi_core::models::ElementMetadata {
                        reference: ElementReference::new(SOURCE_UUID, "p1"),
                        labels: Arc::from([Arc::from("Person")]),
                        effective_from: chrono::Utc::now().timestamp_millis() as u64,
                    },
                    properties: PropertyMapBuilder::new()
                        .with_string("personId", "p1")
                        .with_string("name", "Alice")
                        .with_bool("active", true)
                        .build(),
                },
            })
            .await
            .map_err(|_| anyhow::anyhow!("feed closed"))?;
        let seq = wait_for_snapshot_seq(&core, 1).await?;
        assert_eq!(seq, 1);

        let query = core
            .query_manager()
            .get_query_instance_by_name(
                &drasi_core::ComponentName::try_new("people-query")
                    .expect("fixture component name"),
            )
            .await
            .map_err(anyhow::Error::msg)?;
        let snapshot = query.fetch_snapshot().await?;
        let outbox = query.fetch_outbox(0).await?;
        assert_eq!(snapshot.as_of_sequence, 1);
        assert_eq!(snapshot.to_vec().len(), 1);
        assert!(
            snapshot
                .to_vec()
                .iter()
                .any(|row| row.get("name").and_then(serde_json::Value::as_str) == Some("Alice")),
            "snapshot row must contain Alice"
        );
        assert_eq!(
            outbox
                .results
                .iter()
                .map(|r| r.sequence)
                .collect::<Vec<_>>(),
            vec![1]
        );
        let profiling = outbox
            .results
            .first()
            .and_then(|result| result.profiling.as_ref())
            .expect("staged result must keep query profiling");
        assert!(
            profiling.query_receive_ns.is_some() && profiling.query_core_call_ns.is_some(),
            "pre-commit query timings must survive staging: {profiling:?}"
        );
        assert!(
            profiling.query_core_return_ns.is_some() && profiling.query_send_ns.is_some(),
            "post-commit query timings must be overlaid on the staged result: {profiling:?}"
        );
        let delivered = timeout(Duration::from_secs(10), results.next())
            .await
            .context("query result")?
            .context("query result stream closed")??;
        drop(results);
        core.shutdown().await?;
        vec![delivered.sequence]
    };

    let durable = inspect_durable(&rocks).await?;
    assert_eq!(durable.source_sequence, Some(1), "source checkpoint S");
    assert_eq!(durable.result_sequence, Some(1), "result sequence N");
    assert_eq!(durable.outbox_sequences, vec![1], "outbox key N");
    assert_eq!(durable.live_row_count, 1, "live row set at N");

    assert!(
        sequences.contains(&1),
        "a result subscriber should receive sequence 1, got {sequences:?}"
    );
    Ok(())
}
