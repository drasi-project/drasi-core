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

use anyhow::{Context, Result};
use drasi_core::models::{Element, ElementMetadata, ElementReference, SourceChange};
use drasi_index_rocksdb::RocksDbIndexProvider;
use drasi_lib::{
    application::PropertyMapBuilder,
    computation::v1::{
        ComponentBatch, ComponentDescriptor, ComponentId, ComponentSemanticKind, Endpoint,
        GraphChangeCodec, OutputEnvelope, PipeRequirements, PortDescriptor, PortDirection, PortId,
        StreamId,
    },
    config::QueryConfig,
    queries::output_state::SnapshotStream,
    queries::{FetchError, SnapshotResponse},
    DrasiLib, Query, RecoveryPolicy, StorageBackendRef,
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout, Instant};

const SOURCE: &str = "people";
const QUERY: &str = "names";
const TEXT: &str = "MATCH (p:Person) RETURN p.name AS name";
const UPDATED_TEXT: &str = "MATCH (p:Person) RETURN p.name AS name, p.active AS active";

/// Graph input emitting change envelopes without a producer identity, so
/// persistent queries accept it (the built-in application channel declares a
/// volatile producer, which persistent query storage refuses). Its stream
/// sequence is saved beside the query storage so a reopened input continues
/// after the positions the query has already consumed.
struct Feed {
    descriptor: ComponentDescriptor,
    stream: StreamId,
    receiver: mpsc::Receiver<SourceChange>,
    sequence_file: PathBuf,
    sequence: u64,
}

#[async_trait::async_trait]
impl drasi_lib::computation::v1::ComputationComponent for Feed {
    fn description(&self) -> drasi_lib::computation::v1::ComponentDescription {
        drasi_lib::computation::v1::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait::async_trait]
impl drasi_lib::computation::v1::EnvelopeSource for Feed {
    async fn next(&mut self) -> Result<Option<OutputEnvelope>> {
        let Some(change) = self.receiver.recv().await else {
            return Ok(None);
        };
        self.sequence += 1;
        std::fs::write(&self.sequence_file, self.sequence.to_string())?;
        Ok(Some(OutputEnvelope {
            execution_context: Default::default(),
            port: PortId::try_new("out")?,
            envelope: GraphChangeCodec::encode_changes(
                std::slice::from_ref(&change),
                self.stream.clone(),
                self.sequence,
                Some(chrono::Utc::now()),
            )?,
        }))
    }
}

struct FeedHandle {
    namespace: Arc<str>,
    sender: mpsc::Sender<SourceChange>,
}

fn feed_source(root: &Path, id: ComponentId) -> Result<(ComponentBatch, FeedHandle)> {
    let stream = StreamId::try_new(format!("{id}/out"))?;
    let port = PortId::try_new("out")?;
    let sequence_file = root.join("feed-sequence");
    let sequence = match std::fs::read_to_string(&sequence_file) {
        Ok(saved) => saved.parse()?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
        Err(error) => return Err(error.into()),
    };
    let (sender, receiver) = mpsc::channel(64);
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
        sequence_file,
        sequence,
    };
    let handle = FeedHandle {
        namespace: Arc::from(id.to_string()),
        sender,
    };
    let batch = ComponentBatch::builder()
        .source(
            drasi_core::ComponentName::try_new(SOURCE).expect("fixture component name"),
            Box::new(feed),
        )
        .bind_stream(Endpoint::new(id, port), stream)
        .build()?;
    Ok((batch, handle))
}

fn component_id(instance: &str, name: &str) -> ComponentId {
    let namespace = ComponentId::try_new("1f1f29a9-5710-5d4c-9a85-21c7052c603a")
        .expect("persistent-output namespace");
    let instance =
        ComponentId::derive_owned(&namespace, instance).expect("persistent-output instance ID");
    ComponentId::derive_owned(&instance, name).expect("persistent-output component ID")
}

fn config(text: &str, capacity: usize) -> QueryConfig {
    config_named(
        drasi_core::ComponentName::try_new("names").expect("fixture component name"),
        text,
        capacity,
    )
}

fn config_named(name: drasi_core::ComponentName, text: &str, capacity: usize) -> QueryConfig {
    Query::cypher(name)
        .query(text)
        .from_input_by_name(
            drasi_core::ComponentName::try_new("people").expect("fixture component name"),
        )
        .enable_bootstrap(false)
        .auto_start(true)
        .with_outbox_capacity(capacity)
        .with_storage_backend(StorageBackendRef::Named("rocks".into()))
        .with_recovery_policy(RecoveryPolicy::Strict)
        .build()
        .expect("valid persistent query configuration")
}

async fn build(
    root: &Path,
    instance: &str,
    mut query: QueryConfig,
) -> Result<(DrasiLib, FeedHandle)> {
    let query_name = query.name.clone();
    query.id = Some(component_id(instance, query_name.as_str()));
    let (source, handle) = feed_source(root, component_id(instance, SOURCE))?;
    let core = lib_integration_tests::query_builder()
        .with_id(instance)
        .with_allow_external_component_ids(true)
        .with_components(source)
        .with_query(query)
        .with_index_provider(
            "rocks",
            Arc::new(RocksDbIndexProvider::new(
                root.join("indexes"),
                false,
                false,
            )),
        )
        .build()
        .await?;
    core.start().await?;
    ready_named(&core, &query_name).await?;
    Ok((core, handle))
}

async fn ready(core: &DrasiLib) -> Result<()> {
    ready_named(
        core,
        &drasi_core::ComponentName::try_new("names").expect("fixture component name"),
    )
    .await
}

async fn ready_named(core: &DrasiLib, query: &drasi_core::ComponentName) -> Result<()> {
    let query_id = core.component_by_name(query)?.id().clone();
    timeout(
        Duration::from_secs(15),
        core.component_by_id(&query_id)?.wait_started(),
    )
    .await
    .context("query readiness timed out")??;
    Ok(())
}

async fn insert(source: &FeedHandle, id: &str) -> Result<()> {
    let element = Element::Node {
        metadata: ElementMetadata {
            reference: ElementReference::new(&source.namespace, id),
            labels: Arc::from([Arc::from("Person")]),
            effective_from: chrono::Utc::now().timestamp_millis() as u64,
        },
        properties: PropertyMapBuilder::new()
            .with_string("name", id)
            .with_bool("active", true)
            .build(),
    };
    source
        .sender
        .send(SourceChange::Insert { element })
        .await
        .map_err(|_| anyhow::anyhow!("feed closed"))
}

async fn snapshot(core: &DrasiLib, minimum: u64) -> Result<SnapshotResponse> {
    snapshot_named(
        core,
        &drasi_core::ComponentName::try_new(QUERY).expect("fixture component name"),
        minimum,
    )
    .await
}

async fn snapshot_named(
    core: &DrasiLib,
    name: &drasi_core::ComponentName,
    minimum: u64,
) -> Result<SnapshotResponse> {
    let id = core.component_by_name(name)?.id().clone();
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let diagnostic = match core.query_manager().get_query_instance_by_id(&id).await {
            Ok(query) => match query.fetch_snapshot().await {
                Ok(snapshot) if snapshot.as_of_sequence >= minimum => return Ok(snapshot),
                Ok(snapshot) => format!("output is only at sequence {}", snapshot.as_of_sequence),
                Err(error) => error.to_string(),
            },
            Err(error) => error.to_string(),
        };
        if Instant::now() >= deadline {
            anyhow::bail!("query snapshot did not reach sequence {minimum}: {diagnostic}");
        }
        sleep(Duration::from_millis(10)).await;
    }
}

async fn shutdown(core: DrasiLib, source: FeedHandle) -> Result<()> {
    core.shutdown().await?;
    drop(source);
    drop(core);
    Ok(())
}

async fn keyed(snapshot: SnapshotResponse) -> BTreeMap<u64, serde_json::Value> {
    SnapshotStream::from_snapshot(snapshot)
        .collect_keyed_vec()
        .await
        .into_iter()
        .collect()
}

#[tokio::test]
async fn ordinary_persistent_query_reopens_snapshot_and_trimmed_outbox_without_replaying_input(
) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let instance = "computation-output-reopen";
    let (core, source) = build(directory.path(), instance, config(TEXT, 2)).await?;
    for id in ["one", "two", "three", "four"] {
        insert(&source, id).await?;
    }
    let before = snapshot(&core, 4).await?;
    assert_eq!(before.to_vec().len(), 4);
    let generation = before.output_generation;
    let head = before.as_of_sequence;
    shutdown(core, source).await?;

    let (core, source) = build(directory.path(), instance, config(TEXT, 2)).await?;
    let reopened = snapshot(&core, head).await?;
    assert_eq!(reopened.as_of_sequence, head);
    assert_eq!(reopened.output_generation, generation);
    assert_eq!(keyed(reopened).await, keyed(before).await);
    {
        let query_id = core
            .component_by_name(
                &drasi_core::ComponentName::try_new("names").expect("fixture component name"),
            )?
            .id()
            .clone();
        let query = core
            .query_manager()
            .get_query_instance_by_id(&query_id)
            .await
            .map_err(anyhow::Error::msg)?;
        assert!(!query.is_volatile());
        assert_eq!(query.output_generation().await, generation);
        assert!(matches!(
            query.fetch_outbox(0).await,
            Err(FetchError::OutboxGap(_))
        ));
        let retained = query.fetch_outbox(head - 2).await?;
        assert_eq!(
            retained
                .results
                .iter()
                .map(|result| result.sequence)
                .collect::<Vec<_>>(),
            vec![head - 1, head]
        );
        assert_eq!(retained.output_generation, generation);
    }
    insert(&source, "five").await?;
    let after = snapshot(&core, head + 1).await?;
    assert_eq!(after.as_of_sequence, head + 1);
    assert_eq!(after.to_vec().len(), 5);
    shutdown(core, source).await
}

#[tokio::test]
async fn deleting_and_recreating_a_query_preserves_a_distinct_persistent_output_lifetime(
) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let instance = "computation-output-recreate";
    let mut query_config = config(TEXT, 8);
    query_config.id = Some(component_id(instance, QUERY));
    let (core, source) = build(directory.path(), instance, query_config.clone()).await?;
    insert(&source, "old").await?;
    let old = snapshot(&core, 1).await?;
    let query_id = core
        .component_by_name(
            &drasi_core::ComponentName::try_new("names").expect("fixture component name"),
        )?
        .id()
        .clone();
    let old_reader = core
        .query_manager()
        .get_query_instance_by_id(&query_id)
        .await
        .map_err(anyhow::Error::msg)?;
    core.remove_query_by_name(
        &drasi_core::ComponentName::try_new("names").expect("fixture component name"),
    )
    .await?;
    assert_eq!(old_reader.output_generation().await, old.output_generation);
    drop(old_reader);
    core.add_query(query_config).await?;
    ready(&core).await?;
    let recreated = snapshot(&core, 0).await?;
    assert!(recreated.to_vec().is_empty());
    assert!(recreated.output_generation > old.output_generation);
    insert(&source, "new").await?;
    let current = snapshot(&core, recreated.as_of_sequence + 1).await?;
    assert_eq!(current.to_vec(), vec![serde_json::json!({"name": "new"})]);
    let generation = current.output_generation;
    let head = current.as_of_sequence;
    shutdown(core, source).await?;

    let (core, source) = build(directory.path(), instance, config(TEXT, 8)).await?;
    let reopened = snapshot(&core, head).await?;
    assert_eq!(reopened.output_generation, generation);
    assert_eq!(keyed(reopened).await, keyed(current).await);
    shutdown(core, source).await
}

#[tokio::test]
async fn reconfiguration_resets_persistent_output_and_reopens_the_new_generation() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let instance = "computation-output-update";
    let (core, source) = build(directory.path(), instance, config(TEXT, 8)).await?;
    insert(&source, "old").await?;
    let old = snapshot(&core, 1).await?;
    let old_generation = old.output_generation;
    core.update_query_by_name(
        &drasi_core::ComponentName::try_new("names").expect("fixture component name"),
        config(UPDATED_TEXT, 8),
    )
    .await?;
    ready(&core).await?;
    let reset = snapshot(&core, 0).await?;
    assert!(reset.output_generation > old_generation);
    assert_eq!(reset.as_of_sequence, old.as_of_sequence);
    assert!(reset.to_vec().is_empty());
    insert(&source, "new").await?;
    let current = snapshot(&core, reset.as_of_sequence + 1).await?;
    let mut rows = current.to_vec();
    rows.sort_by_cached_key(|row| row.to_string());
    assert_eq!(
        rows,
        vec![serde_json::json!({"name": "new", "active": true})]
    );
    shutdown(core, source).await?;

    let (core, source) = build(directory.path(), instance, config(UPDATED_TEXT, 8)).await?;
    let reopened = snapshot(&core, current.as_of_sequence).await?;
    assert_eq!(reopened.output_generation, current.output_generation);
    assert_eq!(keyed(reopened).await, keyed(current).await);
    shutdown(core, source).await
}

#[tokio::test]
async fn long_instance_and_query_identifiers_reopen_the_same_persistent_output() -> Result<()> {
    for instance in [
        "http-persist-index-instance",
        "http-persist-index-budget-instance",
    ] {
        let directory = tempfile::tempdir()?;
        let query_name = drasi_core::ComponentName::try_new(format!("{instance}-query"))?;
        let query = config_named(query_name.clone(), TEXT, 8);
        let (core, source) = build(directory.path(), instance, query.clone()).await?;
        insert(&source, "persisted").await?;
        let before = snapshot_named(&core, &query_name, 1).await?;
        assert_eq!(before.as_of_sequence, 1);
        assert_eq!(
            before.to_vec(),
            vec![serde_json::json!({"name": "persisted"})]
        );
        let generation = before.output_generation;
        shutdown(core, source).await?;

        let (core, source) = build(directory.path(), instance, query.clone()).await?;
        let reopened = snapshot_named(&core, &query_name, 1).await?;
        assert_eq!(reopened.output_generation, generation);
        assert_eq!(keyed(reopened).await, keyed(before).await);
        insert(&source, "after-reopen").await?;
        let after = snapshot_named(&core, &query_name, 2).await?;
        assert_eq!(after.as_of_sequence, 2);
        assert_eq!(after.len(), 2);
        shutdown(core, source).await?;
    }
    Ok(())
}
