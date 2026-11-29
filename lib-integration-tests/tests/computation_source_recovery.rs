// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A persistent query reading two durable inputs recovers from each input's
//! own committed position. An input that never delivered anything has no
//! committed position: the query keeps its committed rows and output
//! generation, replays that input from its start and the other input after
//! its position, under both recovery policies.
//!
//! The query can also subscribe late to an admission journal that already
//! holds input for another subscriber: it reads that journal from its own new
//! position, and input admitted while it is down is replayed when it returns,
//! without bootstrapping again. This rebuilds the retired HTTP, gRPC and OTel
//! `durable_ingress_recovery` cases, whose sources now share this journal.

use anyhow::{Context, Result};
use drasi_core::{
    computation::ComputationIndexProvider,
    interface::FailureMode,
    models::{Element, ElementMetadata, ElementReference, SourceChange},
};
use drasi_lib::application::{ApplicationBootstrapProvider, ApplicationSource};
use drasi_lib::computation::v1::*;
use std::{collections::BTreeMap, num::NonZeroUsize, path::Path, sync::Arc, time::Duration};

const GRAPH: &str = "source-recovery";
const QUERY: &str = "1b1f2a44-5c4f-5a0e-9a53-3a0e6cf4e7d1";
const DEADLINE: Duration = Duration::from_secs(15);

struct Input {
    name: &'static str,
    source: &'static str,
    producer: &'static str,
}

const ACTIVE: Input = Input {
    name: "active",
    source: "5d0f3c62-7a3e-5c55-8a5c-2d6b0b9f5a11",
    producer: "8f6e1f0a-3b2c-5d4e-9f8a-1b2c3d4e5f60",
};
const QUIET: Input = Input {
    name: "quiet",
    source: "0b8a7e3d-4c2f-5e1a-8d9b-6c5a4f3e2d10",
    producer: "2a3b4c5d-6e7f-5a8b-9c0d-1e2f3a4b5c6d",
};

fn size(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).expect("nonzero test bound")
}

fn stream(input: &Input) -> Result<StreamId> {
    Ok(StreamId::try_new(format!("{}/out", input.name))?)
}

fn event(input: &Input, sequence: u64, name: &str) -> Result<ChangeEnvelope> {
    GraphChangeCodec::encode_change(
        SourceChange::Insert {
            element: Element::Node {
                metadata: ElementMetadata {
                    reference: ElementReference::new(input.name, name),
                    labels: Arc::from(vec![Arc::from("Item")]),
                    effective_from: sequence,
                },
                properties: serde_json::json!({ "name": name }).into(),
            },
        },
        stream(input)?,
        sequence,
        chrono::DateTime::from_timestamp_millis(i64::try_from(sequence)?),
    )
    .map_err(Into::into)
}

async fn journal(directory: &Path, input: &Input) -> Result<Arc<QosChannel>> {
    let provider = lib_integration_tests::rocksdb_indexes(directory.join(input.name));
    let mut codec = EnvelopeCodec::new(size(1024 * 1024));
    codec.register_schema(GraphChangeCodec::schema())?;
    Ok(QosChannel::persistent_with_recovery(
        QosChannelDefinition {
            stream: stream(input)?,
            capacity: size(8),
            durable: true,
            retention: RetentionPolicy::Backpressure,
        },
        provider
            .create_indexes(GRAPH, &ComponentId::try_new(input.source)?)
            .await?,
        codec,
        input.name,
        QosRecoveryOptions::Admission(AdmissionOptions {
            construction_scope: GRAPH.into(),
            graph_id: GRAPH.into(),
            component_id: ComponentId::try_new(input.source)?,
            failure_scope: FailureMode::ProcessRestart,
            max_producers: size(2),
            receipts_per_producer: size(8),
        }),
    )
    .await?)
}

struct Run {
    graph: ComputationGraph,
    journals: Vec<Arc<QosChannel>>,
    admissions: Vec<Arc<SourceAdmission>>,
    catalog: QueryResultsCatalog,
}

async fn open(directory: &Path, policy: &str) -> Result<Run> {
    let query_factory = lib_integration_tests::query_factory();
    let mut query = query_factory.specification_from_config(
        ComponentId::try_new(QUERY)?,
        serde_json::json!({
            "query": "MATCH (n:Item) RETURN n.name AS name",
            "stream": "query/out",
            "outbox_capacity": 16,
            "recovery": policy,
        }),
    )?;
    let catalog = QueryResultsCatalog::new(GRAPH)?;
    let query_input = Endpoint::new(ComponentId::try_new(QUERY)?, PortId::try_new("in")?);
    let mut builder = ComputationGraph::builder(GRAPH);
    // An empty bootstrap: a reset would lose the committed rows.
    for (dependency, role, handle) in [
        (
            "indexes",
            ResourceRole::IndexBackend,
            lib_integration_tests::index_resource(lib_integration_tests::rocksdb_indexes(
                directory.join("query"),
            )),
        ),
        (
            "catalog",
            ResourceRole::QueryCatalog,
            ResourceHandle::new(ResourceRole::QueryCatalog, Arc::new(catalog.clone())),
        ),
        (
            "bootstrap",
            ResourceRole::Bootstrap,
            ResourceHandle::new(
                ResourceRole::Bootstrap,
                Arc::new(QueryBootstrapResource(Arc::new(
                    ApplicationBootstrapProvider::new(),
                ))),
            ),
        ),
    ] {
        let id = ResourceId::try_new(format!("query-{dependency}"))?;
        query
            .dependencies
            .insert(Arc::from(dependency), vec![id.clone()]);
        builder = builder
            .declare_resource(ResourceSpecification {
                id: id.clone(),
                role,
                ownership: ResourceOwnership::Borrowed,
                binding: Arc::from(format!("query-{dependency}")),
            })?
            .provide_resource(id, handle)?;
    }
    let mut builder = builder.component(ComponentName::try_new("query")?, query, query_factory);
    let mut journals = Vec::new();
    let mut admissions = Vec::new();
    for input in [&ACTIVE, &QUIET] {
        let channel = journal(directory, input).await?;
        let admission = SourceAdmission::new(channel.clone(), PortId::try_new("out")?).await?;
        let source =
            ApplicationSource::durable(ComponentId::try_new(input.source)?, admission.clone())?;
        let output = source.output();
        let resource = ResourceId::try_new(format!("{}-journal", input.name))?;
        builder = builder
            .declare_resource(ResourceSpecification {
                id: resource.clone(),
                role: ResourceRole::StateStore,
                ownership: ResourceOwnership::Borrowed,
                binding: format!("{}-journal", input.name).into(),
            })?
            .provide_resource(resource.clone(), channel.resource())?
            .source(ComponentName::try_new(input.name)?, Box::new(source))
            .bind_stream(output.clone(), stream(input)?)
            .connect(
                EdgeDefinition::new(output, query_input.clone()),
                Box::new(
                    channel
                        .definition()
                        .pipe(resource, "query", SubscriptionStart::Earliest),
                ),
            );
        journals.push(channel);
        admissions.push(admission);
    }
    Ok(Run {
        graph: builder
            .bind_stream(
                Endpoint::new(ComponentId::try_new(QUERY)?, PortId::try_new("out")?),
                StreamId::try_new("query/out")?,
            )
            .build()?,
        journals,
        admissions,
        catalog,
    })
}

async fn admit(
    admission: &SourceAdmission,
    input: &Input,
    sequence: u64,
    name: &str,
) -> Result<()> {
    tokio::time::timeout(DEADLINE, async {
        while !admission.is_active()? {
            tokio::task::yield_now().await;
        }
        anyhow::Ok(())
    })
    .await
    .with_context(|| format!("{} source activation", input.name))??;
    let session = admission
        .register_producer(ComponentId::try_new(input.producer)?)
        .await?;
    let envelope = event(input, sequence, name)?;
    loop {
        match admission.admit(&session, sequence, &envelope).await {
            Err(PipeError::Backend(error))
                if error.downcast_ref::<AdmissionRejection>()
                    == Some(&AdmissionRejection::Busy) =>
            {
                tokio::task::yield_now().await;
            }
            result => return result.map(|_| ()).map_err(Into::into),
        }
    }
}

/// Wait until the query's committed rows are `expected` and return the snapshot.
async fn rows(catalog: &QueryResultsCatalog, expected: &[&str]) -> Result<QueryResultSnapshot> {
    let mut expected: Vec<_> = expected.iter().map(|name| name.to_string()).collect();
    expected.sort();
    tokio::time::timeout(DEADLINE, async {
        loop {
            let snapshot = catalog
                .snapshot(&ComponentId::try_new(QUERY)?, DEADLINE)
                .await?;
            let mut names = snapshot
                .rows
                .values()
                .map(|row| {
                    Ok(QueryChangeCodec::row_values_to_json(
                        &QueryChangeCodec::decode_row(row)?.values,
                    )["name"]
                        .as_str()
                        .context("row name")?
                        .to_string())
                })
                .collect::<Result<Vec<_>>>()?;
            names.sort();
            if names == expected {
                return anyhow::Ok(snapshot);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .with_context(|| format!("query rows did not become {expected:?}"))?
}

async fn shutdown(run: Run, control: GraphControl) -> Result<()> {
    control.cancel();
    let Run {
        mut graph,
        journals,
        admissions,
        ..
    } = run;
    graph.shutdown().await?;
    drop((graph, admissions));
    for journal in journals {
        journal.shutdown().await?;
    }
    Ok(())
}

async fn scenario(policy: &str) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let mut run = open(directory.path(), policy).await?;
    let running = run.graph.start()?;
    let control = running.control();
    let work = async {
        control.startup_report().await?;
        admit(&run.admissions[0], &ACTIVE, 1, "committed").await?;
        let before = rows(&run.catalog, &["committed"]).await?;
        control
            .component_handle_by_id(&ComponentId::try_new(QUERY)?)?
            .stop()
            .await?;
        admit(&run.admissions[0], &ACTIVE, 2, "active-missed").await?;
        admit(&run.admissions[1], &QUIET, 1, "quiet-missed").await?;
        for journal in &run.journals {
            let progress = journal.progress().await?;
            anyhow::ensure!(progress.accepted > progress.processed["query"]);
        }
        anyhow::Ok(before)
    };
    let (running, before) = tokio::time::timeout(Duration::from_secs(30), async {
        let work = async {
            let result = work.await;
            control.cancel();
            result
        };
        tokio::join!(running, work)
    })
    .await?;
    assert!(matches!(running, Err(GraphError::Cancelled)), "{running:?}");
    let before = before?;
    shutdown(run, control).await?;

    let mut run = open(directory.path(), policy).await?;
    let running = run.graph.start()?;
    let control = running.control();
    let work = async {
        let result = async {
            control.startup_report().await?;
            let recovered = rows(
                &run.catalog,
                &["committed", "active-missed", "quiet-missed"],
            )
            .await?;
            assert_eq!(
                recovered.generation, before.generation,
                "{policy}: a missing checkpoint of one input must not reset the query"
            );
            assert_eq!(recovered.as_of_sequence, before.as_of_sequence + 2);
            for journal in &run.journals {
                tokio::time::timeout(DEADLINE, async {
                    loop {
                        let progress = journal.progress().await?;
                        if progress.processed["query"] == progress.accepted {
                            return anyhow::Ok(());
                        }
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                })
                .await
                .context("journal fully processed after recovery")??;
            }
            anyhow::Ok(())
        }
        .await;
        control.cancel();
        result
    };
    let (running, work) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(running, work)
    })
    .await?;
    assert!(matches!(running, Err(GraphError::Cancelled)), "{running:?}");
    work?;
    shutdown(run, control).await
}

/// Admits `name` to the active journal before any query exists, while an
/// earlier subscriber holds the journal's input.
async fn admit_before_the_query(directory: &Path, sequence: u64, name: &str) -> Result<()> {
    let channel = journal(directory, &ACTIVE).await?;
    channel
        .subscribe("audit", SubscriptionStart::Earliest)
        .await?;
    let session = channel
        .register_producer(ComponentId::try_new(ACTIVE.producer)?)
        .await?;
    channel
        .admit(&session, sequence, &event(&ACTIVE, sequence, name)?)
        .await?;
    channel.shutdown().await?;
    Ok(())
}

async fn late_subscriber_scenario(policy: &str) -> Result<()> {
    let directory = tempfile::tempdir()?;
    admit_before_the_query(directory.path(), 1, "early").await?;
    let mut run = open(directory.path(), policy).await?;
    let running = run.graph.start()?;
    let control = running.control();
    let work = async {
        control.startup_report().await?;
        let before = rows(&run.catalog, &["early"]).await?;
        control
            .component_handle_by_id(&ComponentId::try_new(QUERY)?)?
            .stop()
            .await?;
        admit(&run.admissions[0], &ACTIVE, 2, "missed").await?;
        let progress = run.journals[0].progress().await?;
        anyhow::ensure!(progress.processed["query"] == 1 && progress.accepted == 2);
        assert_eq!(
            progress.processed["audit"], 0,
            "the query's position is its own"
        );
        anyhow::Ok(before)
    };
    let (running, before) = tokio::time::timeout(Duration::from_secs(30), async {
        let work = async {
            let result = work.await;
            control.cancel();
            result
        };
        tokio::join!(running, work)
    })
    .await?;
    assert!(matches!(running, Err(GraphError::Cancelled)), "{running:?}");
    let before = before?;
    shutdown(run, control).await?;

    let mut run = open(directory.path(), policy).await?;
    let running = run.graph.start()?;
    let control = running.control();
    let work = async {
        let result = async {
            control.startup_report().await?;
            let recovered = rows(&run.catalog, &["early", "missed"]).await?;
            assert_eq!(
                recovered.generation, before.generation,
                "{policy}: the returning subscriber must not bootstrap again"
            );
            assert_eq!(recovered.as_of_sequence, before.as_of_sequence + 1);
            let progress = run.journals[0].progress().await?;
            assert_eq!(progress.processed["audit"], 0);
            anyhow::Ok(())
        }
        .await;
        control.cancel();
        result
    };
    let (running, work) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(running, work)
    })
    .await?;
    assert!(matches!(running, Err(GraphError::Cancelled)), "{running:?}");
    work?;
    shutdown(run, control).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_subscriber_replays_its_journal_without_bootstrapping_again_strict() -> Result<()> {
    late_subscriber_scenario("strict").await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_subscriber_replays_its_journal_without_bootstrapping_again_auto_reset() -> Result<()>
{
    late_subscriber_scenario("auto_reset").await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn recovery_keeps_committed_rows_when_only_one_input_has_a_checkpoint() -> Result<()> {
    for policy in ["strict", "auto_reset"] {
        scenario(policy)
            .await
            .with_context(|| format!("recovery policy {policy}"))?;
    }
    Ok(())
}
