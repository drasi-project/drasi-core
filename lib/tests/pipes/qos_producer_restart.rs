// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A persistent query reads its source through a persistent `qos` channel,
//! and the instance restarts on the same store.
//!
//! - A durable source (an admitted source, whose journal is the channel)
//!   continues its numbering, and the query gets each change once.
//! - A source that numbers its changes again in each process and marks no
//!   producer identity on them (as the mock source does) is refused by the
//!   channel after a restart ("QoS producer sequence regressed, changed, or
//!   is outside retained retry history"). Accepting its new numbering at the
//!   channel alone is not enough: the query keeps its input progress in the
//!   producer's numbering and would drop the restarted source's first changes
//!   as already handled. Ignored until the fix is decided.

use std::{
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result};
use drasi_lib::application::ApplicationContext;
use drasi_lib::channels::ResultDiff;
use drasi_lib::graph::{
    ComponentId, ComponentName, ConstructedComponent, GraphChangeCodec, InputEnvelope,
    ProducerSession, QueryChangeCodec, SourceAdmission, StreamId,
};
use drasi_lib::DrasiLib;
use tokio::sync::mpsc;

use crate::support::{
    definition,
    feed::{self, FeedHandle},
};

const RENUMBERING: &str = r#"
version: 1
storage:
  main: {kind: application}
sources:
  orders: {kind: application}
transformers:
  names:
    kind: drasi.query/indexed
    storage: main
    bootstrap: none
    inputs: [{from: orders, pipe: {kind: qos, storage: main, capacity: 64}}]
    config: {query: "MATCH (o:Order) RETURN o.name AS name"}
reactions:
  watch: {kind: application, completion: accepted, inputs: [names]}
"#;

const DURABLE: &str = r#"
version: 1
storage:
  main: {kind: application}
sources:
  orders: {kind: application, admission: {storage: main}}
transformers:
  names:
    kind: drasi.query/indexed
    storage: main
    bootstrap: none
    inputs: [orders]
    config: {query: "MATCH (o:Order) RETURN o.name AS name"}
reactions:
  watch: {kind: application, completion: accepted, inputs: [names]}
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
                admission.admit(session, *sequence, &envelope).await?;
                Ok(())
            }
        }
    }
}

struct Run {
    core: DrasiLib,
    input: Input,
    output: mpsc::Receiver<InputEnvelope>,
}

async fn run(graph: &str, directory: &Path) -> Result<Run> {
    let application = definition::Application::default();
    let feed = Arc::new(Mutex::new(None));
    let admission = Arc::new(Mutex::new(None));
    let builder = definition::builder(graph).with_application_component("orders", {
        let (feed, admission) = (feed.clone(), admission.clone());
        move |context: ApplicationContext| {
            if let Some(service) = &context.admission {
                *admission.lock().expect("admission") = Some(service.clone());
                let source = drasi_lib::application::ApplicationSource::durable_for(&context)?;
                return Ok(ConstructedComponent::source(Box::new(source)));
            }
            let (source, handle) = feed::feed_for(&context)?;
            *feed.lock().expect("feed") = Some(handle);
            Ok(ConstructedComponent::source(source))
        }
    });
    let core = application
        .reaction(builder, "watch")
        .with_predictable_component_ids(true)
        .with_index_provider(
            "main",
            Arc::new(drasi_index_rocksdb::testing::provider(directory)),
        )
        .build()
        .await?;
    core.start().await?;
    for name in ["orders", "names", "watch"] {
        core.component_by_name(&ComponentName::try_new(name)?)?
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
        None => Input::Feed(feed.lock().expect("feed").take().context("the feed")?),
    };
    Ok(Run {
        core,
        input,
        output: application.output("watch"),
    })
}

/// The names the query adds in the results `output` receives, until there
/// are `count`.
async fn received(output: &mut mpsc::Receiver<InputEnvelope>, count: usize) -> Result<Vec<String>> {
    let mut names = Vec::new();
    while names.len() < count {
        let input = tokio::time::timeout(Duration::from_secs(10), output.recv())
            .await
            .context("the reaction received nothing")?
            .context("the reaction closed")?;
        for result in QueryChangeCodec::to_query_result(&input.envelope)?.results {
            let ResultDiff::Add { data, .. } = result else {
                anyhow::bail!("unexpected result: {result:?}");
            };
            names.push(data["name"].as_str().context("a name")?.to_owned());
        }
    }
    Ok(names)
}

/// Two changes, a restart on the same store, then three more: the query
/// adds each once, in order.
async fn restarted(graph: &str) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let mut first = run(graph, directory.path()).await?;
    for name in ["o1", "o2"] {
        first.input.insert(name).await?;
    }
    assert_eq!(received(&mut first.output, 2).await?, ["o1", "o2"]);
    first.core.shutdown().await?;
    drop(first);

    let mut second = run(graph, directory.path()).await?;
    for name in ["o3", "o4", "o5"] {
        second.input.insert(name).await?;
    }
    assert_eq!(received(&mut second.output, 3).await?, ["o3", "o4", "o5"]);
    second.core.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_durable_source_continues_through_its_persistent_journal_after_a_restart() -> Result<()> {
    tokio::time::timeout(Duration::from_secs(60), restarted(DURABLE))
        .await
        .context("the durable source's changes did not arrive in time")?
}

#[tokio::test]
#[ignore = "a source that numbers its changes again in each process cannot restart into a persistent qos channel; the fix awaits a decision"]
async fn a_renumbering_source_continues_through_a_persistent_qos_channel_after_a_restart(
) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(60), restarted(RENUMBERING))
        .await
        .context("the restarted source's changes did not arrive in time")?
}
