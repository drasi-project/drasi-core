// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

use std::{num::NonZeroUsize, sync::Arc, time::Duration};

use drasi_lib::application::ApplicationReaction;
use drasi_lib::application::{ApplicationSource, ApplicationSourceHandle, PropertyMapBuilder};
use drasi_lib::graph::*;
use drasi_lib::{DrasiLib, Query};
use tokio::sync::{Mutex, Notify};

fn query_output() -> Endpoint {
    Endpoint::new(
        ComponentId::try_new("0b5a3a20-3de2-5515-97d6-e1a809ad423b").expect("query ID"),
        PortId::try_new("out").expect("output port"),
    )
}

async fn instance(reaction: ApplicationReaction) -> (DrasiLib, ApplicationSourceHandle) {
    tokio::time::timeout(Duration::from_secs(10), build_instance(reaction))
        .await
        .expect("reaction registration and startup must complete")
}

async fn build_instance(reaction: ApplicationReaction) -> (DrasiLib, ApplicationSourceHandle) {
    let source_id =
        ComponentId::try_new("6bdd092c-a72d-57ed-b567-7023f22e60ad").expect("source ID");
    let core = lib_integration_tests::query_builder()
        .with_id("plugin-application-query")
        .build()
        .await
        .expect("library");
    let stream = StreamId::try_new(format!("{source_id}/out")).expect("source stream");
    let (source, source_handle) = ApplicationSource::channel(
        "plugin-application-query",
        ComponentBatch::GRAPH_ID,
        source_id.clone(),
        stream.clone(),
        NonZeroUsize::new(16).expect("capacity"),
    )
    .expect("application source");
    let output = source.output();
    let input = reaction.input();
    core.add_components(
        ComponentBatch::builder()
            .source(
                drasi_lib::graph::ComponentName::try_new("source").expect("fixture component name"),
                Box::new(source),
            )
            .bind_stream(output.clone(), stream)
            .build()
            .expect("source batch"),
    )
    .await
    .expect("source addition");
    let pipeline = core
        .pipeline()
        .expect("pipeline builder")
        .graph_source(output)
        .expect("source binding")
        .query({
            let config = Query::cypher(
                drasi_lib::ComponentName::try_new("q1").expect("fixture component name"),
            )
            .query("MATCH (p:Person) RETURN p.name AS name")
            .with_input_by_id(source_id)
            .enable_bootstrap(false)
            .build();
            config.with_assigned_id(query_output().component)
        })
        .build()
        .expect("query batch");
    core.add_components(pipeline).await.expect("query addition");
    let addition = ComponentBatch::builder()
        .reaction(
            drasi_lib::graph::ComponentName::try_new("fixture-addition-1")
                .expect("fixture component name"),
            Box::new(reaction),
        )
        .connect(
            EdgeDefinition::new(query_output(), input),
            Box::new(BoundedPipeConfig { capacity: 1 }),
        )
        .build()
        .expect("managed reaction batch");
    core.add_components(addition)
        .await
        .expect("reaction addition");
    let status = core
        .reconcile_desired_state()
        .await
        .expect("managed reaction reconciliation");
    assert!(status.converged(), "{status:?}");
    let component = core
        .component_by_name(
            &drasi_lib::ComponentName::try_new("fixture-addition-1")
                .expect("fixture component name"),
        )
        .expect("managed reaction");
    component.wait_created().await.expect("reaction creation");
    core.start().await.expect("start instance");
    component.wait_started().await.expect("reaction readiness");
    (core, source_handle)
}

async fn insert_person(
    source: &ApplicationSourceHandle,
    id: &str,
    name: &str,
    age: i64,
) -> anyhow::Result<()> {
    let properties = PropertyMapBuilder::new()
        .with_string("name", name)
        .with_integer("age", age)
        .build();
    Ok(source
        .send_node_insert(id, vec!["Person"], properties)
        .await?)
}

fn assert_result(envelope: &ChangeEnvelope, name: &str) {
    assert_eq!(
        QueryChangeCodec::metadata(envelope)
            .expect("query metadata")
            .query_id,
        query_output().component.clone()
    );
    assert_eq!(envelope.changes().operations().len(), 1);
    let ChangeOperation::Added { after, .. } = &envelope.changes().operations()[0] else {
        panic!("expected an added query row");
    };
    let row = QueryChangeCodec::decode_row(after).expect("query row");
    assert_eq!(
        QueryChangeCodec::row_values_to_json(&row.values)["name"],
        name
    );
}

#[tokio::test(flavor = "current_thread")]
async fn query_plugin_delivers_envelopes_without_a_reaction_adapter() {
    let (reaction, mut receiver) = ApplicationReaction::channel(
        drasi_lib::ComponentId::try_new("32606929-f479-52cb-a21c-afcd2651a9bd")
            .expect("fixture UUID"),
        QueryChangeCodec::schema().descriptor().clone(),
        NonZeroUsize::new(1).unwrap(),
    )
    .unwrap();
    let (core, source) = instance(reaction).await;
    let component = core
        .component_by_name(
            &drasi_lib::ComponentName::try_new("fixture-addition-1")
                .expect("fixture component name"),
        )
        .unwrap();
    for (id, name) in [("p1", "Alice"), ("p2", "Bob"), ("p3", "Carol")] {
        insert_person(&source, id, name, 30).await.unwrap();
        let input = tokio::time::timeout(Duration::from_secs(5), receiver.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(input.port.as_str(), "in");
        assert_result(&input.envelope, name);
        tokio::time::timeout(Duration::from_secs(5), component.stop())
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), component.start())
            .await
            .unwrap()
            .unwrap();
    }
    core.shutdown().await.unwrap();
    receiver.close();
    assert!(receiver.recv().await.is_none());
}

#[tokio::test(flavor = "current_thread")]
async fn query_awaits_application_callback_completion() {
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let results = Arc::new(Mutex::new(Vec::new()));
    let callback_entered = entered.clone();
    let callback_release = release.clone();
    let callback_results = results.clone();
    let reaction = ApplicationReaction::callback(
        drasi_lib::ComponentId::try_new("32606929-f479-52cb-a21c-afcd2651a9bd")
            .expect("fixture UUID"),
        QueryChangeCodec::schema().descriptor().clone(),
        move |input| {
            let entered = callback_entered.clone();
            let release = callback_release.clone();
            let results = callback_results.clone();
            async move {
                entered.notify_one();
                release.notified().await;
                results.lock().await.push(input.envelope);
                Ok(())
            }
        },
    )
    .unwrap();
    let (core, source) = instance(reaction).await;
    insert_person(&source, "p1", "Alice", 30).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    assert!(results.lock().await.is_empty());
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), async {
        while results.lock().await.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    core.shutdown().await.unwrap();
    let received = results.lock().await;
    assert_eq!(received.len(), 1);
    assert_result(&received[0], "Alice");
}

/// An application reaction with a snapshot input starts from its query's
/// current results, and starts from them again after a restart, so it holds
/// every row once and receives no change twice.
#[tokio::test(flavor = "current_thread")]
async fn a_snapshot_input_starts_from_the_current_results_at_every_start() -> anyhow::Result<()> {
    use drasi_lib::test_support::results::{self, ViewEvent};
    let core = lib_integration_tests::query_builder()
        .with_id("application-snapshot-input")
        .build()
        .await?;
    let source_id = ComponentId::try_new("1f0c7a52-5b8e-4f43-9a3e-6a2d3f8e0b11")?;
    let stream = StreamId::try_new(format!("{source_id}/out"))?;
    let (source, people) = ApplicationSource::channel(
        "application-snapshot-input",
        ComponentBatch::GRAPH_ID,
        source_id,
        stream.clone(),
        NonZeroUsize::new(16).expect("capacity"),
    )?;
    let output = source.output();
    core.add_components(
        ComponentBatch::builder()
            .source(ComponentName::try_new("source")?, Box::new(source))
            .bind_stream(output, stream)
            .build()?,
    )
    .await?;
    core.add_continuous_model(
        Query::cypher(ComponentName::try_new("people")?)
            .query("MATCH (p:Person) RETURN p.name AS name")
            .with_input_by_name(ComponentName::try_new("source")?)
            .enable_bootstrap(false)
            .build(),
    )
    .await?;
    core.start().await?;
    let query = lib_integration_tests::component_id(&core, "people")?;
    let rows = |count: usize| move |rows: &[serde_json::Value]| rows.len() == count;
    let work = async {
        insert_person(&people, "a", "Alice", 30).await?;
        insert_person(&people, "b", "Bob", 40).await?;
        results::wait_query_rows_by_name(&core, "people", Duration::from_secs(10), rows(2)).await?;

        // A reaction added now starts from the two rows, not from nothing.
        let view = results::add(&core, "view", &["people"]).await?;
        view.wait_rows(query.as_str(), rows(2), Duration::from_secs(10))
            .await?;
        insert_person(&people, "c", "Carol", 50).await?;
        view.wait_rows(query.as_str(), rows(3), Duration::from_secs(10))
            .await?;

        // A restart starts from the three rows again; the next change arrives once.
        let name = ComponentName::try_new("view")?;
        core.stop_reaction_by_name(&name).await?;
        core.start_reaction_by_name(&name).await?;
        insert_person(&people, "d", "Dan", 60).await?;
        view.wait_rows(query.as_str(), rows(4), Duration::from_secs(10))
            .await?;
        let events = view.events();
        let replaced: Vec<usize> = events
            .iter()
            .filter_map(|event| match event {
                ViewEvent::Replaced { results, .. } => Some(results.len()),
                ViewEvent::Changed { .. } => None,
            })
            .collect();
        assert_eq!(replaced, [2, 3], "{events:?}");
        let changed = events
            .iter()
            .filter(|event| matches!(event, ViewEvent::Changed { .. }))
            .count();
        assert_eq!(changed, 2, "{events:?}");
        Ok::<_, anyhow::Error>(())
    }
    .await;
    core.shutdown().await?;
    work
}

/// A reaction that acts on every change of its query
/// ([`ApplicationReaction::with_covered_changes`]): a snapshot input, read
/// over a persistent `qos` pipe, on RocksDB, as Agent Activator's
/// commitment writers read their queries.
mod covered_changes {
    use std::sync::atomic::{AtomicBool, Ordering};

    use anyhow::Context as _;
    use drasi_core::models::{
        Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange,
    };
    use drasi_lib::application::{snapshot_input, ApplicationContext, COVERED_PORT};

    use super::*;

    const WAIT: Duration = Duration::from_secs(30);
    /// The client that admits the items: its sequence survives a restart in
    /// the source's journal.
    const CLIENT: &str = "2c8f4b1e-7d3a-5e6f-8a9b-0c1d2e3f4a5b";
    const DEFINITION: &str = r#"
version: 1
stateStores:
  main: {kind: drasi.state-store/application}
sources:
  items: {kind: drasi.source/application, admission: {stateStore: main}}
continuousModels:
  matching:
    kind: drasi.continuous-model/query
    stateStore: main
    bootstrap: none
    inputs: [items]
    config: {query: "MATCH (i:Item) RETURN i.name AS name"}
reactions:
  writer:
    kind: drasi.reaction/application
    completion: handled
    inputs: [{from: matching, pipe: {kind: qos, stateStore: main, capacity: 16}}]
"#;

    /// The writer: records each envelope it handles as its port and its
    /// operations (`+` added, `-` deleted, `~` updated), and handles nothing
    /// while `down` is set, as a process that has stopped.
    #[derive(Clone, Default)]
    struct Writer {
        handled: Arc<std::sync::Mutex<Vec<String>>>,
        changed: Arc<Notify>,
        down: Arc<AtomicBool>,
    }

    impl Writer {
        fn handle(&self, input: InputEnvelope) -> anyhow::Result<()> {
            anyhow::ensure!(
                !self.down.load(Ordering::Acquire),
                "the writer stopped before storing the change"
            );
            let operations: String = input
                .envelope
                .changes()
                .operations()
                .iter()
                .map(|operation| match operation {
                    ChangeOperation::Added { .. } => '+',
                    ChangeOperation::Deleted { .. } => '-',
                    ChangeOperation::Updated { .. } => '~',
                })
                .collect();
            self.handled
                .lock()
                .expect("handled")
                .push(format!("{} {operations}", input.port));
            self.changed.notify_waiters();
            Ok(())
        }

        fn handled(&self) -> Vec<String> {
            self.handled.lock().expect("handled").clone()
        }

        async fn wait(&self, expected: &[&str]) -> anyhow::Result<()> {
            tokio::time::timeout(WAIT, async {
                loop {
                    let changed = self.changed.notified();
                    tokio::pin!(changed);
                    changed.as_mut().enable();
                    if self.handled().len() >= expected.len() {
                        return;
                    }
                    changed.await;
                }
            })
            .await
            .with_context(|| format!("the writer handled {:?}", self.handled()))?;
            assert_eq!(self.handled(), expected);
            Ok(())
        }
    }

    struct Instance {
        core: DrasiLib,
        admission: Arc<SourceAdmission>,
        session: ProducerSession,
        sequence: u64,
    }

    impl Instance {
        async fn start(directory: &std::path::Path, writer: &Writer) -> anyhow::Result<Self> {
            let admission = Arc::new(std::sync::Mutex::new(None));
            let core = DrasiLib::builder()
                .with_component_factories(lib_integration_tests::query_registry())
                .with_management_resources(lib_integration_tests::host_resources())
                .with_state_store(
                    "main",
                    Arc::new(drasi_state_store_rocksdb::testing::provider(directory)),
                )
                .with_predictable_component_ids(true)
                .with_application_component("items", {
                    let admission = admission.clone();
                    move |context: ApplicationContext| {
                        *admission.lock().expect("admission") = context.admission.clone();
                        let source = ApplicationSource::durable_for(&context)?;
                        Ok(ConstructedComponent::source(Box::new(source)))
                    }
                })
                .with_application_component(
                    "writer",
                    snapshot_input({
                        let writer = writer.clone();
                        move |context: ApplicationContext| {
                            let writer = writer.clone();
                            let reaction =
                                ApplicationReaction::callback_for(&context, move |input| {
                                    let result = writer.handle(input);
                                    async move { result }
                                })?
                                .with_covered_changes();
                            Ok(ConstructedComponent::reaction(Box::new(reaction)))
                        }
                    }),
                )
                .with_definition_yaml(DEFINITION)
                .build()
                .await?;
            tokio::time::timeout(WAIT, core.start()).await??;
            for name in ["items", "matching", "writer"] {
                tokio::time::timeout(
                    WAIT,
                    core.component_by_name(&ComponentName::try_new(name)?)?
                        .wait_started(),
                )
                .await??;
            }
            let admission = admission
                .lock()
                .expect("admission")
                .take()
                .context("the source's admission")?;
            admission.wait_active().await?;
            let session = admission
                .register_producer(ComponentId::try_new(CLIENT)?)
                .await?;
            let next = admission.producer_status(&session).await?.next_sequence;
            Ok(Self {
                core,
                admission,
                session,
                sequence: next.map_or(0, |next| next - 1),
            })
        }

        /// Admits `change` as one envelope, retrying while the admission is
        /// busy.
        async fn admit(&mut self, change: SourceChange) -> anyhow::Result<()> {
            self.sequence += 1;
            let envelope = GraphChangeCodec::encode_changes(
                &[change],
                StreamId::try_new("client/out")?,
                self.sequence,
                None,
            )?;
            loop {
                match self
                    .admission
                    .admit(&self.session, self.sequence, &envelope)
                    .await
                {
                    Err(PipeError::Backend(error))
                        if error.downcast_ref::<AdmissionRejection>()
                            == Some(&AdmissionRejection::Busy) =>
                    {
                        tokio::task::yield_now().await;
                    }
                    result => {
                        result?;
                        return Ok(());
                    }
                }
            }
        }

        /// Waits until the query holds `count` rows.
        async fn rows(&self, count: usize) -> anyhow::Result<()> {
            drasi_lib::test_support::results::wait_query_rows_by_name(
                &self.core,
                "matching",
                WAIT,
                |rows| rows.len() == count,
            )
            .await?;
            Ok(())
        }
    }

    fn metadata(name: &str) -> ElementMetadata {
        ElementMetadata {
            reference: ElementReference::new("items", name),
            labels: Arc::from([Arc::from("Item")]),
            effective_from: 1000,
        }
    }

    fn join(name: &str) -> SourceChange {
        SourceChange::Insert {
            element: Element::Node {
                metadata: metadata(name),
                properties: ElementPropertyMap::from(serde_json::json!({"name": name})),
            },
        }
    }

    fn leave(name: &str) -> SourceChange {
        SourceChange::Delete {
            metadata: metadata(name),
        }
    }

    /// The query's row leaves and joins again while the writer cannot store
    /// either change, and the instance stops. After the restart the writer
    /// starts from the row, then receives the leave and the rejoin the
    /// starting state already covers, in order, on `covered`, then the next
    /// change on `in`.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_leave_and_rejoin_around_a_crash_reach_the_reaction_in_order() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let writer = Writer::default();
        let mut first = Instance::start(directory.path(), &writer).await?;
        writer.wait(&["bootstrap "]).await?;
        first.admit(join("a")).await?;
        writer.wait(&["bootstrap ", "in +"]).await?;

        writer.down.store(true, Ordering::Release);
        first.admit(leave("a")).await?;
        first.rows(0).await?;
        first.admit(join("a")).await?;
        first.rows(1).await?;
        // The process ends before the writer confirms either change.
        let _ = tokio::time::timeout(WAIT, first.core.shutdown()).await;
        drop(first);

        writer.down.store(false, Ordering::Release);
        writer.handled.lock().expect("handled").clear();
        let mut second = Instance::start(directory.path(), &writer).await?;
        let covered = |operations: &str| format!("{COVERED_PORT} {operations}");
        writer
            .wait(&["bootstrap +", &covered("-"), &covered("+")])
            .await?;
        second.admit(join("b")).await?;
        writer
            .wait(&["bootstrap +", &covered("-"), &covered("+"), "in +"])
            .await?;
        tokio::time::timeout(WAIT, second.core.shutdown()).await??;
        Ok(())
    }
}
