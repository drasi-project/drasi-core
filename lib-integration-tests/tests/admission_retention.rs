// Copyright 2026 The Drasi Authors.
// Licensed under the Apache License, Version 2.0.

//! A persistent query over a lossy admission journal that lost input it has
//! not read: `Strict` refuses to start and `AutoReset` resets, bootstraps
//! again and continues after the lost positions.

use anyhow::{Context, Result};
use drasi_core::{
    graph::IndexProvider,
    interface::FailureMode,
    models::{Element, ElementMetadata, ElementPropertyMap, ElementReference, SourceChange},
};
use drasi_host_sdk::plugins::{
    IndexProviderRequest, PluginLibrary, ProviderCreateRequest, ProviderScope,
};
use drasi_lib::application::{
    ApplicationBootstrapProvider, ApplicationReaction, ApplicationSource,
};
use drasi_lib::graph::*;
use std::{collections::BTreeSet, num::NonZeroUsize, path::Path, sync::Arc, time::Duration};
use tokio::sync::RwLock;

const GRAPH: &str = "admission-retention";
const SOURCE: &str = "8e4daf7b-2ea0-555a-8546-199f53b070f1";
const QUERY: &str = "bcabe476-8ac6-5d54-8fe4-8f803b96ab96";

fn size(value: usize) -> NonZeroUsize {
    NonZeroUsize::new(value).expect("nonzero test bound")
}

fn change(name: &str) -> SourceChange {
    SourceChange::Insert {
        element: Element::Node {
            metadata: ElementMetadata {
                reference: ElementReference::new("input", name),
                labels: Arc::from(vec![Arc::from("Item")]),
                effective_from: 1,
            },
            properties: ElementPropertyMap::from(serde_json::json!({ "name": name })),
        },
    }
}

async fn indexes(root: &Path) -> Result<Arc<dyn IndexProvider>> {
    let plugin = PluginLibrary::from_definition(drasi_index_rocksdb::provider::plugin()?)?;
    let entry = plugin
        .index_providers()
        .first()
        .context("RocksDB index provider factory")?
        .clone();
    entry
        .create(&IndexProviderRequest {
            request: ProviderCreateRequest {
                implementation: entry.metadata().implementation.clone(),
                configuration_version: entry.metadata().configuration_version,
                configuration: serde_json::json!({"path": "indexes"}),
                scope: ProviderScope {
                    instance: GRAPH.into(),
                    graph: None,
                    resource: "indexes".into(),
                },
            },
            storage_root: Some(root.into()),
        })
        .await
}

/// A durable journal that keeps only its two newest records.
async fn journal(provider: &dyn IndexProvider) -> Result<Arc<QosChannel>> {
    let mut codec = EnvelopeCodec::new(size(1024 * 1024));
    codec.register_schema(GraphChangeCodec::schema())?;
    Ok(QosChannel::persistent_with_recovery(
        QosChannelDefinition {
            stream: StreamId::try_new("input/out")?,
            capacity: size(2),
            durable: true,
            retention: RetentionPolicy::PruneOldest,
        },
        provider
            .create_indexes(
                GRAPH,
                &ComponentId::try_new("00000000-0000-0000-0000-000000000132")?,
            )
            .await?,
        codec,
        "application",
        QosRecoveryOptions::Admission(AdmissionOptions {
            construction_scope: GRAPH.into(),
            graph_id: GRAPH.into(),
            component_id: ComponentId::try_new(SOURCE)?,
            failure_scope: FailureMode::ProcessRestart,
            max_producers: size(1),
            receipts_per_producer: size(16),
        }),
    )
    .await?)
}

async fn admit(
    admission: &SourceAdmission,
    session: &ProducerSession,
    sequence: u64,
    name: &str,
) -> Result<()> {
    let input = GraphChangeCodec::encode_change(
        change(name),
        StreamId::try_new("input/out")?,
        sequence,
        None,
    )?;
    loop {
        match admission.admit(session, sequence, &input).await {
            Err(PipeError::Backend(error))
                if error.downcast_ref::<AdmissionRejection>()
                    == Some(&AdmissionRejection::Busy) =>
            {
                tokio::task::yield_now().await;
            }
            result => return result.map(drop).map_err(Into::into),
        }
    }
}

async fn rows(catalog: &QueryResultsCatalog, expected: &[&str]) -> Result<()> {
    let expected: BTreeSet<String> = expected.iter().map(|name| (*name).to_owned()).collect();
    let query = ComponentId::try_new(QUERY)?;
    let mut last = BTreeSet::new();
    let reached = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            // A snapshot waits for a commit in flight; poll briefly.
            let Ok(snapshot) = catalog.snapshot(&query, Duration::from_millis(200)).await else {
                continue;
            };
            last = snapshot
                .rows
                .values()
                .map(|row| {
                    let values = QueryChangeCodec::row_values_to_json(
                        &QueryChangeCodec::decode_row(row)?.values,
                    );
                    values["name"]
                        .as_str()
                        .map(str::to_owned)
                        .context("row has a name")
                })
                .collect::<Result<_>>()?;
            if last == expected {
                return Ok::<_, anyhow::Error>(());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    match reached {
        Ok(result) => result,
        Err(_) => anyhow::bail!("expected rows {expected:?}, have {last:?}"),
    }
}

async fn scenario(policy: &str) -> Result<()> {
    let directory = tempfile::tempdir()?;
    let provider = indexes(directory.path()).await?;
    let journal = journal(provider.as_ref()).await?;
    let admission = SourceAdmission::new(journal.clone(), PortId::try_new("out")?).await?;
    let source_id = ComponentId::try_new(SOURCE)?;
    let source = ApplicationSource::durable(source_id.clone(), admission.clone())?;
    let output = source.output();
    // The application's current state, from which the query bootstraps.
    let current = Arc::new(RwLock::new(Vec::new()));
    let query_id = ComponentId::try_new(QUERY)?;
    let query_factory = lib_integration_tests::query_factory();
    let mut query = query_factory.specification_from_config(
        query_id.clone(),
        serde_json::json!({
            "query": "MATCH (n:Item) RETURN n.name AS name",
            "stream": "query/out",
            "outboxCapacity": 16,
            "recovery": policy,
        })
        .into(),
    )?;
    let catalog = QueryResultsCatalog::new(GRAPH)?;
    let journal_id = ResourceId::try_new("journal")?;
    let mut builder = Graph::builder(GRAPH)
        .declare_resource(ResourceSpecification {
            id: journal_id.clone(),
            role: ResourceRole::StateStore,
            ownership: ResourceOwnership::Borrowed,
            binding: "application-input".into(),
        })?
        .provide_resource(journal_id.clone(), journal.resource())?;
    for (dependency, role, handle) in [
        (
            "indexes",
            ResourceRole::IndexBackend,
            QueryIndexProviderResource::handle(ResourceRole::IndexBackend, provider.clone()),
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
                    ApplicationBootstrapProvider::with_shared_data(current.clone()),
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
    let query_output = Endpoint::new(query_id.clone(), PortId::try_new("out")?);
    let (reaction, mut received) = ApplicationReaction::channel(
        ComponentId::try_new("00000000-0000-0000-0000-000000000136")?,
        QueryChangeCodec::schema().descriptor().clone(),
        size(64),
    )?;
    let reaction_input = reaction.input();
    // Results are read from the catalogue; the reaction only drains them.
    let drain = tokio::spawn(async move { while received.recv().await.is_some() {} });
    let mut graph = builder
        .source(ComponentName::try_new("input")?, Box::new(source))
        .component(ComponentName::try_new("names")?, query, query_factory)
        .reaction(ComponentName::try_new("results")?, Box::new(reaction))
        .bind_stream(output.clone(), StreamId::try_new("input/out")?)
        .bind_stream(query_output.clone(), StreamId::try_new("query/out")?)
        .connect(
            EdgeDefinition::new(
                output,
                Endpoint::new(query_id.clone(), PortId::try_new("in")?),
            ),
            Box::new(
                journal
                    .definition()
                    .pipe(journal_id, "query", SubscriptionStart::Earliest),
            ),
        )
        .connect(
            EdgeDefinition::new(query_output, reaction_input),
            Box::new(BoundedPipeConfig { capacity: 8 }),
        )
        .build()?;
    let run = graph.start()?;
    let control = run.control();
    let work = async {
        let result = async {
            control.startup_report().await?;
            tokio::time::timeout(Duration::from_secs(3), async {
                while !admission.is_active()? {
                    tokio::task::yield_now().await;
                }
                Ok::<_, anyhow::Error>(())
            })
            .await??;
            let session = admission.register_producer(ComponentId::generate()).await?;
            let mut sequence = 0;
            let mut send = |name: &'static str| {
                sequence += 1;
                let (current, admission, session) = (current.clone(), &admission, &session);
                async move {
                    current.write().await.push(change(name));
                    admit(admission, session, sequence, name).await
                }
            };
            send("committed").await?;
            rows(&catalog, &["committed"]).await?;
            let query = control.component_handle_by_id(&query_id)?;
            query.stop().await?;
            // The journal keeps only "retained" and "latest".
            for name in ["pruned", "retained", "latest"] {
                send(name).await?;
            }
            assert_eq!(journal.progress().await?.earliest_available, Some(3));
            let restarted = control.component_handle_by_id(&query_id)?.start().await;
            if policy == "strict" {
                let error = restarted.expect_err("Strict must not skip lost input");
                assert!(
                    format!("{error:#}").contains("explicit reset under Strict recovery"),
                    "unexpected failure: {error:#}"
                );
                assert_eq!(journal.progress().await?.processed["query"], 1);
            } else {
                restarted?;
                rows(&catalog, &["committed", "pruned", "retained", "latest"]).await?;
                send("after-reset").await?;
                rows(
                    &catalog,
                    &["committed", "pruned", "retained", "latest", "after-reset"],
                )
                .await?;
                // The query acknowledges its input after the commit that
                // publishes the rows, so wait for the acknowledgement.
                let accepted = journal.progress().await?.accepted;
                assert_eq!(accepted, 5);
                while journal.progress().await?.processed["query"] < accepted {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                assert_eq!(journal.progress().await?.processed["query"], 5);
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        control.cancel();
        result
    };
    let (run, work) =
        tokio::time::timeout(Duration::from_secs(30), async { tokio::join!(run, work) }).await?;
    let cleanup = graph.shutdown().await;
    work?;
    assert!(matches!(run, Err(GraphError::Cancelled)), "{run:?}");
    cleanup?;
    drop(graph);
    drain.abort();
    journal.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lost_admission_input_fails_strict_and_resets_under_auto_reset() -> Result<()> {
    scenario("strict").await?;
    scenario("autoReset").await
}
