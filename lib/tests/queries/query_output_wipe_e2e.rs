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

//! In-process wipe tests for #823 using a persistent RocksDB index.

use crate::support::{query as query_support, results};

use anyhow::{Context, Result};
use drasi_core::graph::StateStore;
use drasi_lib::application::PropertyMapBuilder;
use drasi_lib::builder::QueryConfigBuilder;
use drasi_lib::graph::LifecycleState;
use drasi_lib::state_stores::StateStoreRef;
use drasi_lib::test_support::BuildWithQueries as _;
use drasi_lib::{DrasiLib, Query};
use drasi_state_store_rocksdb::{
    provider::RocksDbGraphStateStore, RocksDbMemoryBudget, RocksIndexOptions,
};
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;

const SOURCE_ID: &str = "test-source";
const QUERY_V1: &str = "MATCH (p:Person) RETURN p.name AS name, p.age AS age";
const QUERY_V2: &str = "MATCH (p:Person) RETURN p.name AS name, p.age AS age, p.age AS age2";
// The query plugin assesses valid semantic updates (QUERY_V2 is accepted and
// rebuilds the output); an unparsable query is an update it rejects.
const QUERY_REJECTED: &str = "MATCH (p:Person RETURN p.name";

/// Graph input emitting change envelopes without a producer identity, so
/// persistent queries accept it (the built-in application channel declares a
/// volatile producer, which persistent query storage refuses).
struct Feed {
    descriptor: drasi_lib::graph::ComponentDescriptor,
    stream: drasi_lib::graph::StreamId,
    receiver: tokio::sync::mpsc::Receiver<drasi_core::models::SourceChange>,
    sequence: u64,
}

#[async_trait::async_trait]
impl drasi_lib::graph::Component for Feed {
    /// The test numbers its changes the same way in every process, so a
    /// subscriber that kept its position restarts from it (M1.a).
    fn claims(&self) -> drasi_lib::graph::InstanceClaims {
        drasi_lib::graph::InstanceClaims::new().providing(drasi_lib::graph::Claim::any_output(
            drasi_lib::graph::Capability::RestartableOutput,
        ))
    }
    fn description(&self) -> drasi_lib::graph::ComponentDescription {
        drasi_lib::graph::ComponentDescription::undeclared()
    }
    fn descriptor(&self) -> &drasi_lib::graph::ComponentDescriptor {
        &self.descriptor
    }
    drasi_lib::passive_component_lifecycle!();
}

#[async_trait::async_trait]
impl drasi_lib::graph::Source for Feed {
    async fn next(&mut self) -> anyhow::Result<Option<drasi_lib::graph::OutputEnvelope>> {
        let Some(change) = self.receiver.recv().await else {
            return Ok(None);
        };
        self.sequence += 1;
        Ok(Some(drasi_lib::graph::OutputEnvelope {
            execution_context: Default::default(),
            port: drasi_lib::graph::PortId::try_new("out")?,
            envelope: drasi_lib::graph::GraphChangeCodec::encode_changes(
                std::slice::from_ref(&change),
                self.stream.clone(),
                self.sequence,
                Some(chrono::Utc::now()),
            )?,
        }))
    }
}

#[derive(Clone)]
struct FeedHandle {
    namespace: Arc<str>,
    sender: tokio::sync::mpsc::Sender<drasi_core::models::SourceChange>,
}

impl FeedHandle {
    async fn send_node_insert(
        &self,
        id: &str,
        labels: Vec<&str>,
        properties: drasi_core::models::ElementPropertyMap,
    ) -> Result<()> {
        let element = drasi_core::models::Element::Node {
            metadata: drasi_core::models::ElementMetadata {
                reference: drasi_core::models::ElementReference::new(&self.namespace, id),
                labels: labels.into_iter().map(Arc::from).collect(),
                effective_from: chrono::Utc::now().timestamp_millis() as u64,
            },
            properties,
        };
        self.sender
            .send(drasi_core::models::SourceChange::Insert { element })
            .await
            .map_err(|_| anyhow::anyhow!("feed closed"))
    }
}

/// A [`Feed`] named `name`, ready to add to an instance.
fn feed_source(name: &str, id: &str) -> (drasi_lib::graph::ComponentBatch, FeedHandle) {
    use drasi_lib::graph::{
        ComponentBatch, ComponentDescriptor, ComponentId, Endpoint, GraphChangeCodec,
        PipeRequirements, PortDescriptor, PortDirection, PortId, StreamId,
    };
    let id = ComponentId::try_new(id).expect("fixture UUID");
    let stream = StreamId::try_new(format!("{id}/out")).expect("source stream");
    let port = PortId::try_new("out").expect("output port");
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
        )
        .expect("source descriptor"),
        stream: stream.clone(),
        receiver,
        sequence: 0,
    };
    let batch = ComponentBatch::builder()
        .source(
            drasi_core_types::ComponentName::try_new(name).expect("fixture component name"),
            Box::new(feed),
        )
        .bind_stream(Endpoint::new(id, port), stream)
        .build()
        .expect("source batch");
    (
        batch,
        FeedHandle {
            namespace: Arc::from(name),
            sender,
        },
    )
}

fn persistent_query(text: &str) -> Query {
    Query::cypher(text)
        .input("test-source")
        .auto_start(true)
        .bootstrap(false)
        .outbox_capacity(100)
        .state_store("rocks")
        .id(
            drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
                .expect("explicit persistent owner UUID"),
        )
}

async fn insert_person(handle: &FeedHandle, id: &str, name: &str, age: i64) -> Result<()> {
    let props = PropertyMapBuilder::new()
        .with_string("name", name)
        .with_integer("age", age)
        .build();
    handle.send_node_insert(id, vec!["Person"], props).await
}

async fn wait_for_status(
    core: &DrasiLib,
    id: &drasi_core_types::ComponentName,
    expected: LifecycleState,
) -> Result<()> {
    crate::support::wait_state(core, id.as_str(), &[expected], Duration::from_secs(10)).await?;
    Ok(())
}

async fn wait_for_seq(core: &DrasiLib, min_seq: u64) -> Result<u64> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let snapshot = results::snapshot(core, "q1").await?;
        if snapshot.as_of_sequence >= min_seq {
            return Ok(snapshot.as_of_sequence);
        }
        if tokio::time::Instant::now() >= deadline {
            anyhow::bail!(
                "snapshot did not reach seq {min_seq}; got {}",
                snapshot.as_of_sequence
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn build_core(tmp: &TempDir, query_text: &str) -> Result<(DrasiLib, FeedHandle)> {
    let (mock_source, handle) = feed_source(SOURCE_ID, "00000000-0000-0000-0000-00000000002c");
    let rocks: Arc<dyn StateStore> = Arc::new(RocksDbGraphStateStore::new(
        tmp.path(),
        RocksIndexOptions::new(
            false,
            false,
            RocksDbMemoryBudget::from_total_budget_bytes(32 << 20).expect("memory budget"),
        ),
    ));
    let core = query_support::builder()
        .with_allow_external_component_ids(true)
        .with_id("query-output-wipe-e2e")
        .with_components(mock_source)
        .with_state_store("rocks", rocks)
        .build()
        .await?;
    query_support::declare_application_store(&core, "rocks").await?;
    core.add_continuous_model("q1", persistent_query(query_text))
        .await?;
    core.start().await?;
    wait_for_status(
        &core,
        &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        LifecycleState::Running,
    )
    .await?;
    Ok((core, handle))
}

#[tokio::test]
async fn unassessed_query_change_preserves_output_in_process() -> Result<()> {
    let tmp = TempDir::new()?;
    let (core, handle) = build_core(&tmp, QUERY_V1).await?;

    insert_person(&handle, "p1", "Alice", 30).await?;
    insert_person(&handle, "p2", "Bob", 25).await?;
    insert_person(&handle, "p3", "Carol", 40).await?;
    assert_eq!(wait_for_seq(&core, 3).await?, 3);

    let before = results::outbox(&core, "q1").await?;
    assert_eq!(
        (
            before.outbox_size,
            before.outbox_earliest_seq,
            before.outbox_latest_seq
        ),
        (3, 1, 3)
    );
    let hash_v1 = results::snapshot(&core, "q1").await?.config_hash;

    let error = core
        .update_component("q1", |entry| entry.setting("query", QUERY_REJECTED))
        .await
        .expect_err("the query factory rejects an unparsable update");
    // A definition the plugin refuses is refused at the query's entry.
    assert!(
        matches!(&error, drasi_lib::DrasiError::Refused(refused)
            if refused.issues.iter().any(|issue| issue.location.starts_with("continuousModels.q1"))),
        "{error:#}"
    );
    wait_for_status(
        &core,
        &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        LifecycleState::Running,
    )
    .await?;

    let snapshot = results::snapshot(&core, "q1").await?;
    assert_eq!(snapshot.as_of_sequence, 3);
    assert_eq!(snapshot.len(), 3, "rejection must retain committed rows");
    assert_eq!(snapshot.config_hash, hash_v1);
    let outbox = results::outbox(&core, "q1").await?;
    assert_eq!(
        (outbox.outbox_size, outbox.outbox_latest_seq),
        (3, 3),
        "no new result is produced by a rejected configuration"
    );

    insert_person(&handle, "p4", "Dana", 22).await?;
    assert_eq!(wait_for_seq(&core, 4).await?, 4);
    let after = results::outbox(&core, "q1").await?;
    assert_eq!((after.outbox_size, after.outbox_latest_seq), (4, 4));
    assert_eq!(
        results::snapshot(&core, "q1").await?.config_hash,
        snapshot.config_hash
    );

    core.shutdown().await.result?;
    Ok(())
}

/// [`persistent_query`] in the query form. The delete-and-recreate tests
/// stay on it, and on the old by-ID removal: removing the only user of an
/// entry's persistent store retires the store's recovery domain, which needs
/// a stopped instance, the `retire` directive and the store's own removal
/// (7.5), and this fixture's supplied source cannot be built again after a
/// stop.
fn persistent_query_config(text: &str) -> drasi_lib::config::QueryConfig {
    let mut query = QueryConfigBuilder::cypher(
        drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
    )
    .query(text)
    .with_input_by_name(
        drasi_core_types::ComponentName::try_new("test-source").expect("fixture component name"),
    )
    .auto_start(true)
    .enable_bootstrap(false)
    .with_outbox_capacity(100)
    .with_state_store(StateStoreRef::Named("rocks".to_string()))
    .build();
    query.id = Some(
        drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")
            .expect("explicit persistent owner UUID"),
    );
    query
}

/// [`build_core`] with the query in the query form.
async fn build_query_form_core(tmp: &TempDir) -> Result<(DrasiLib, FeedHandle)> {
    let (mock_source, handle) = feed_source(SOURCE_ID, "00000000-0000-0000-0000-00000000002c");
    let rocks: Arc<dyn StateStore> = Arc::new(RocksDbGraphStateStore::new(
        tmp.path(),
        RocksIndexOptions::new(
            false,
            false,
            RocksDbMemoryBudget::from_total_budget_bytes(32 << 20).expect("memory budget"),
        ),
    ));
    let core = DrasiLib::builder()
        .with_allow_external_component_ids(true)
        .with_query_factory(query_support::query_factory())
        .with_id("query-output-wipe-e2e")
        .with_components(mock_source)
        .with_state_store("rocks", rocks)
        .build_with_queries([persistent_query_config(QUERY_V1)])
        .await?;
    core.start().await?;
    wait_for_status(
        &core,
        &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        LifecycleState::Running,
    )
    .await?;
    Ok((core, handle))
}

/// Deletes `q1` by ID and adds it again, in the query form.
async fn recreate(core: &DrasiLib) -> Result<()> {
    let id = drasi_lib::ComponentId::try_new("00000000-0000-0000-0000-00000000002b")?;
    core.remove_component_by_id(&id, Default::default())
        .await
        .context("remove q1")?;
    core.add_continuous_model_config(persistent_query_config(QUERY_V1))
        .await
        .context("add q1 again")?;
    Ok(())
}

#[tokio::test]
async fn delete_and_recreate_same_query_id_starts_at_sequence_zero() -> Result<()> {
    let tmp = TempDir::new()?;
    let (core, handle) = build_query_form_core(&tmp).await?;

    insert_person(&handle, "p1", "Alice", 30).await?;
    insert_person(&handle, "p2", "Bob", 25).await?;
    assert_eq!(wait_for_seq(&core, 2).await?, 2);

    recreate(&core).await?;
    wait_for_status(
        &core,
        &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        LifecycleState::Running,
    )
    .await?;
    let snapshot = results::snapshot(&core, "q1").await?;
    assert_eq!(snapshot.as_of_sequence, 0);
    assert!(snapshot.is_empty());
    let outbox = results::outbox(&core, "q1").await?;
    assert_eq!((outbox.outbox_size, outbox.outbox_latest_seq), (0, 0));

    insert_person(&handle, "p3", "Carol", 40).await?;
    assert_eq!(wait_for_seq(&core, 1).await?, 1);

    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn delete_and_recreate_advances_output_generation() -> Result<()> {
    let tmp = TempDir::new()?;
    let (core, handle) = build_query_form_core(&tmp).await?;

    insert_person(&handle, "p1", "Alice", 30).await?;
    assert_eq!(wait_for_seq(&core, 1).await?, 1);
    let gen_before = results::snapshot(&core, "q1").await?.output_generation;

    recreate(&core).await?;
    wait_for_status(
        &core,
        &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        LifecycleState::Running,
    )
    .await?;
    let snapshot = results::snapshot(&core, "q1").await?;
    assert!(
        snapshot.output_generation > gen_before,
        "recreate must advance past persisted generation {gen_before}, got {}",
        snapshot.output_generation
    );

    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn stop_query_same_config_preserves_output() -> Result<()> {
    let tmp = TempDir::new()?;
    let (core, handle) = build_core(&tmp, QUERY_V1).await?;

    insert_person(&handle, "p1", "Alice", 30).await?;
    insert_person(&handle, "p2", "Bob", 25).await?;
    assert_eq!(wait_for_seq(&core, 2).await?, 2);

    core.stop_component("q1").await?;
    wait_for_status(
        &core,
        &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        LifecycleState::Stopped,
    )
    .await?;
    core.start_component("q1").await?;
    wait_for_status(
        &core,
        &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        LifecycleState::Running,
    )
    .await?;
    let snapshot = results::snapshot(&core, "q1").await?;
    assert_eq!(snapshot.as_of_sequence, 2);
    assert_eq!(snapshot.len(), 2);
    let outbox = results::outbox(&core, "q1").await?;
    assert_eq!(
        (
            outbox.outbox_size,
            outbox.outbox_earliest_seq,
            outbox.outbox_latest_seq
        ),
        (2, 1, 2)
    );

    insert_person(&handle, "p3", "Carol", 40).await?;
    assert_eq!(wait_for_seq(&core, 3).await?, 3);

    core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn rejected_change_followed_by_unchanged_query_does_not_lock() -> Result<()> {
    let tmp = TempDir::new()?;
    let (core, handle) = build_core(&tmp, QUERY_V1).await?;

    insert_person(&handle, "p1", "Alice", 30).await?;
    assert_eq!(wait_for_seq(&core, 1).await?, 1);

    let error = core
        .update_component("q1", |entry| entry.setting("query", QUERY_REJECTED))
        .await
        .expect_err("the query factory rejects an unparsable update");
    // A definition the plugin refuses is refused at the query's entry.
    assert!(
        matches!(&error, drasi_lib::DrasiError::Refused(refused)
            if refused.issues.iter().any(|issue| issue.location.starts_with("continuousModels.q1"))),
        "{error:#}"
    );
    wait_for_status(
        &core,
        &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        LifecycleState::Running,
    )
    .await?;
    core.update_component("q1", |entry| entry).await?;
    wait_for_status(
        &core,
        &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        LifecycleState::Running,
    )
    .await?;

    insert_person(&handle, "p2", "Bob", 25).await?;
    assert_eq!(wait_for_seq(&core, 2).await?, 2);

    core.shutdown().await.result?;
    Ok(())
}

fn volatile_query(text: &str) -> Query {
    Query::cypher(text)
        .input("test-source")
        .auto_start(true)
        .bootstrap(false)
        .outbox_capacity(100)
}

#[tokio::test]
async fn volatile_recreation_and_removal_succeed() -> Result<()> {
    let (mock_source, handle) = feed_source(SOURCE_ID, "00000000-0000-0000-0000-00000000002c");
    let core = query_support::builder()
        .with_allow_external_component_ids(true)
        .with_id("query-output-wipe-volatile")
        .with_components(mock_source)
        .build()
        .await?;
    core.add_continuous_model("q1", volatile_query(QUERY_V1))
        .await?;
    core.start().await?;
    wait_for_status(
        &core,
        &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        LifecycleState::Running,
    )
    .await?;

    insert_person(&handle, "p1", "Alice", 30).await?;
    insert_person(&handle, "p2", "Bob", 25).await?;
    assert_eq!(wait_for_seq(&core, 2).await?, 2);

    crate::support::remove(&core, "q1").await?;
    core.add_continuous_model("q1", volatile_query(QUERY_V2))
        .await?;
    wait_for_status(
        &core,
        &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        LifecycleState::Running,
    )
    .await?;
    let snapshot = results::snapshot(&core, "q1").await?;
    assert_eq!(snapshot.as_of_sequence, 0);
    assert!(snapshot.is_empty());

    crate::support::remove(&core, "q1").await?;
    core.add_continuous_model("q1", volatile_query(QUERY_V1))
        .await?;
    wait_for_status(
        &core,
        &drasi_core_types::ComponentName::try_new("q1").expect("fixture component name"),
        LifecycleState::Running,
    )
    .await?;
    insert_person(&handle, "p3", "Carol", 40).await?;
    assert_eq!(wait_for_seq(&core, 1).await?, 1);

    core.shutdown().await.result?;
    Ok(())
}
