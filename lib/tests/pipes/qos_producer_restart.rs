// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A persistent query reads its source through a persistent `qos` channel,
//! and the instance restarts on the same store.
//!
//! - A durable source (an admitted source, whose journal is the channel)
//!   continues its numbering, and the query gets each change once.
//! - A source that numbers its changes again in each process and marks no
//!   producer identity on them (as the mock source does) gets the
//!   incarnation the graph assigns at each start: the channel and the query
//!   order its changes by `(incarnation, sequence)`, so its new numbering
//!   follows what the earlier process left, and nothing is dropped as
//!   already handled.

use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result};
use drasi_lib::application::ApplicationContext;
use drasi_lib::channels::ResultDiff;
use drasi_lib::graph::{
    AdmissionRejection, ComponentId, ComponentName, ConstructedComponent, GraphChangeCodec,
    GraphProducerProgress, InputEnvelope, PipeError, ProducerSession, QueryChangeCodec,
    SourceAdmission, StreamId,
};
use drasi_lib::DrasiLib;
use tokio::sync::mpsc;

use crate::support::{
    definition,
    feed::{self, FeedHandle},
};

const RENUMBERING: &str = r#"
version: 1
stateStores:
  main: {kind: drasi.state-store/application}
sources:
  orders: {kind: drasi.source/application}
continuousModels:
  names:
    kind: drasi.continuous-model/query
    stateStore: main
    bootstrap: none
    inputs: [{from: orders, pipe: {kind: qos, stateStore: main, capacity: 64}}]
    config: {query: "MATCH (o:Order) RETURN o.name AS name"}
reactions:
  watch: {kind: drasi.reaction/application, completion: accepted, inputs: [names]}
"#;

const DURABLE: &str = r#"
version: 1
stateStores:
  main: {kind: drasi.state-store/application}
sources:
  orders: {kind: drasi.source/application, admission: {stateStore: main}}
continuousModels:
  names:
    kind: drasi.continuous-model/query
    stateStore: main
    bootstrap: none
    inputs: [orders]
    config: {query: "MATCH (o:Order) RETURN o.name AS name"}
reactions:
  watch: {kind: drasi.reaction/application, completion: accepted, inputs: [names]}
"#;

/// How a run's source is fed.
enum Input {
    Feed(FeedHandle),
    Admission(Arc<SourceAdmission>, ProducerSession, u64),
}

impl Input {
    async fn insert(&mut self, name: &str) -> Result<()> {
        let change = drasi_core::models::SourceChange::Insert {
            element: drasi_core::models::Element::Node {
                metadata: drasi_core::models::ElementMetadata {
                    reference: drasi_core::models::ElementReference::new("orders", name),
                    labels: Arc::from([Arc::from("Order")]),
                    effective_from: 0,
                },
                properties: drasi_core::models::ElementPropertyMap::from(
                    serde_json::json!({"name": name}),
                ),
            },
        };
        match self {
            Self::Feed(feed) => feed.send(change).await,
            Self::Admission(admission, session, sequence) => {
                *sequence += 1;
                let envelope = GraphChangeCodec::encode_change(
                    change,
                    StreamId::try_new("client/out")?,
                    *sequence,
                    None,
                )?;
                // Admission refuses with Busy while the channel's state is in
                // use, such as by the query reading the journal; admit the
                // same sequence again.
                loop {
                    match admission.admit(session, *sequence, &envelope).await {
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
        }
    }
}

struct Run {
    core: DrasiLib,
    input: Input,
    output: mpsc::Receiver<InputEnvelope>,
    /// Every feed the instance built, in order.
    feeds: Arc<Mutex<Vec<FeedHandle>>>,
}

async fn run(graph: &str, directory: &Path) -> Result<Run> {
    let application = definition::Application::default();
    let feeds = Arc::new(Mutex::new(Vec::new()));
    let admission = Arc::new(Mutex::new(None));
    let builder = definition::builder(graph).with_application_component("orders", {
        let (feeds, admission) = (feeds.clone(), admission.clone());
        move |context: ApplicationContext| {
            if let Some(service) = &context.admission {
                *admission.lock().expect("admission") = Some(service.clone());
                let source = drasi_lib::application::ApplicationSource::durable_for(&context)?;
                return Ok(ConstructedComponent::source(Box::new(source)));
            }
            let (source, handle) = feed::feed_for(&context)?;
            feeds.lock().expect("feeds").push(handle);
            Ok(ConstructedComponent::source(source))
        }
    });
    let core = application
        .reaction(builder, "watch")
        .with_predictable_component_ids(true)
        .with_state_store(
            "main",
            Arc::new(drasi_state_store_rocksdb::testing::provider(directory)),
        )
        .build()
        .await?;
    core.start().await?;
    for name in ["orders", "names", "watch"] {
        core.graph_control()?
            .component_handle_by_name(&ComponentName::try_new(name)?)?
            .wait_started()
            .await?;
    }
    let admission = admission.lock().expect("admission").take();
    let input = match admission {
        Some(service) => {
            service.wait_active().await?;
            let session = service
                .register_producer(ComponentId::try_new(
                    "5b0c6a1e-2f4d-5c8b-9a7e-3d1f0b2c4e6a",
                )?)
                .await?;
            // The journal keeps the client's session and sequence.
            let next = service.producer_status(&session).await?.next_sequence;
            Input::Admission(service, session, next.map_or(0, |next| next - 1))
        }
        None => Input::Feed(
            feeds
                .lock()
                .expect("feeds")
                .last()
                .cloned()
                .context("the feed")?,
        ),
    };
    Ok(Run {
        core,
        input,
        output: application.output("watch"),
        feeds,
    })
}

/// The names the query adds in the results `output` receives, until there
/// are `count`, and the incarnation of the query's output they carry.
async fn received(
    output: &mut mpsc::Receiver<InputEnvelope>,
    count: usize,
) -> Result<(Vec<String>, u64)> {
    let mut names = Vec::new();
    let mut incarnations = std::collections::BTreeSet::new();
    while names.len() < count {
        let input = tokio::time::timeout(Duration::from_secs(10), output.recv())
            .await
            .context("the reaction received nothing")?
            .context("the reaction closed")?;
        incarnations.insert(
            GraphProducerProgress::from_query_envelope(&input.envelope)?
                .context("the query marks its output")?
                .identity()
                .incarnation(),
        );
        for result in QueryChangeCodec::to_query_result(&input.envelope)?.results {
            let ResultDiff::Add { data, .. } = result else {
                anyhow::bail!("unexpected result: {result:?}");
            };
            names.push(data["name"].as_str().context("a name")?.to_owned());
        }
    }
    anyhow::ensure!(incarnations.len() == 1, "{incarnations:?}");
    Ok((names, incarnations.into_iter().next().unwrap_or(0)))
}

/// Two changes, a restart on the same store, then three more: the query
/// adds each once, in order, and its durable output keeps its incarnation.
async fn restarted(graph: &str) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let mut first = run(graph, directory.path()).await?;
    for name in ["o1", "o2"] {
        first.input.insert(name).await?;
    }
    let (names, incarnation) = received(&mut first.output, 2).await?;
    assert_eq!(names, ["o1", "o2"]);
    first.core.shutdown().await.result?;
    drop(first);

    let mut second = run(graph, directory.path()).await?;
    for name in ["o3", "o4", "o5"] {
        second.input.insert(name).await?;
    }
    let (names, kept) = received(&mut second.output, 3).await?;
    assert_eq!(names, ["o3", "o4", "o5"]);
    assert_eq!(kept, incarnation, "a durable output keeps its incarnation");
    second.core.shutdown().await.result?;
    Ok(())
}

/// The source recreated in the running instance (a `replace` directive)
/// is a new object: it continues its port's numbering and the graph assigns
/// it a higher incarnation, so its changes follow the earlier object's
/// through the persistent channel.
async fn recreated() -> Result<()> {
    use drasi_contracts::configuration_change::Directive;
    use drasi_lib::definition::ExportOptions;
    use drasi_lib::management::ApplyOptions;
    let directory = tempfile::tempdir()?;
    let mut run = run(RENUMBERING, directory.path()).await?;
    run.input.insert("o1").await?;
    assert_eq!(received(&mut run.output, 1).await?.0, ["o1"]);
    let export = run.core.export_definition(ExportOptions::default()).await?;
    run.core
        .apply(export.clone())
        .options(ApplyOptions {
            request_id: Some("replace".into()),
            directives: vec![Directive::Replace(vec!["orders".into()])],
            ..ApplyOptions::default()
        })
        .await?;
    let orders = || -> Result<_> {
        Ok(run
            .core
            .graph_control()?
            .component_handle_by_name(&ComponentName::try_new("orders")?)?
            .observed()?)
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if run.feeds.lock().expect("feeds").len() == 2
                && orders().is_ok_and(|observed| observed.started)
            {
                return anyhow::Ok(());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .context("the source was not recreated")??;
    let recreated = run.feeds.lock().expect("feeds").pop().context("the feed")?;
    let mut input = Input::Feed(recreated);
    input.insert("o2").await?;
    assert_eq!(received(&mut run.output, 1).await?.0, ["o2"]);
    assert!(orders()?.failure.is_none());
    run.core.shutdown().await.result?;
    Ok(())
}

#[tokio::test]
async fn a_recreated_source_continues_through_its_persistent_channel() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(60), recreated())
        .await
        .context("the recreated source's change did not arrive in time")?
}

#[tokio::test]
async fn a_durable_source_continues_through_its_persistent_journal_after_a_restart() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(60), restarted(DURABLE))
        .await
        .context("the durable source's changes did not arrive in time")?
}

#[tokio::test]
async fn a_renumbering_source_continues_through_a_persistent_qos_channel_after_a_restart(
) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(60), restarted(RENUMBERING))
        .await
        .context("the restarted source's changes did not arrive in time")?
}
